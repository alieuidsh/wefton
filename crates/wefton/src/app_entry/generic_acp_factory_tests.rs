#[test]
fn generic_acp_factory_refuses_without_retained_binding() {
    let mut req = open_request("agent-fixture", false);
    req.mode = "acp".into();
    req.runtime_id = "github.copilot".into();
    let err = match super::super::runtime_factories::GenericAcpFactory::embedded("github.copilot")
        .maker()
        .make(&req)
    {
        Ok(_) => panic!("must refuse without retained binding"),
        Err(e) => e,
    };
    assert_eq!(
        err.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "acp_retained_binding_required".into()
        ))
    );
}

#[test]
fn generic_acp_config_uses_manifest_acp_args_and_auth_home() {
    let mut req = open_request("agent-fixture", false);
    req.mode = "acp".into();
    req.runtime_id = "github.copilot".into();
    let manifest = wefton_transports::acp_manifest::manifest_for("github.copilot").unwrap();
    let config = wefton_transports::acp_driver::acp_session_config(&req, &manifest).unwrap();
    assert_eq!(
        config.argv,
        vec![
            "--acp".to_string(),
            "--no-auto-update".to_string(),
            "--disable-builtin-mcps".to_string(),
            "--log-dir".to_string(),
            "/var/lib/wefton-state".to_string(),
            "--no-custom-instructions".to_string(),
        ]
    );
    assert!(!config.env_from.contains_key("COPILOT_HOME"));
    assert_eq!(
        config.env_literals["COPILOT_HOME"],
        "/var/lib/wefton-state/.copilot"
    );
    assert_eq!(config.command, "copilot");
}

#[test]
fn generic_acp_factory_constructs_transport_with_retained_binding() {
    let mut req = request("github.copilot");
    req.mode = "acp".into();
    req.retained_backend = Some(RetainedRuntimeBinding::new_scoped(
        Arc::new(Backend::default()),
        spawn_request(Vec::new()),
        started(),
        Arc::new(RefusedProcess::default()),
    ));
    let _made = super::super::runtime_factories::GenericAcpFactory::embedded("github.copilot")
        .maker()
        .make(&req)
        .expect("ACP transport constructs with retained binding");
}

#[test]
fn grok_acp_mode_routes_through_generic_acp_factory() {
    // Grok in acp mode is served by the generic ACP factory
    // (manifest argv `agent --no-leader stdio`), not the one-shot transport. --no-leader keeps it from
    // joining a shared leader process outside its sandbox through
    // ~/.grok/leader.sock.
    let manifest = wefton_transports::acp_manifest::manifest_for("xai.grok").unwrap();
    assert_eq!(
        manifest.launch.args,
        vec![
            "agent".to_string(),
            "--no-leader".to_string(),
            "stdio".to_string()
        ]
    );
    let mut req = request("xai.grok");
    req.mode = "acp".into();
    req.retained_backend = Some(RetainedRuntimeBinding::new_scoped(
        Arc::new(Backend::default()),
        spawn_request(Vec::new()),
        started(),
        Arc::new(RefusedProcess::default()),
    ));
    let made = super::super::runtime_factories::GenericAcpFactory::embedded("xai.grok")
        .maker()
        .make(&req);
    assert!(made.is_ok());
    // A level in the model's name beside another explicit level: the
    // maker refuses instead of dropping the name's level.
    req.model = wefton_contracts::wire_model::WireModelId::resolve(
        "xai.grok",
        &[],
        Some("grok-4.7-medium"),
    );
    for (told, conflict) in [("medium", false), ("low", true)] {
        req.effort = Some(told.into());
        let made = super::super::runtime_factories::GenericAcpFactory::embedded("xai.grok")
            .maker()
            .make(&req);
        // The same level twice goes on to the next check (no list is read here).
        let reason = made.err().and_then(|error| error.details.get("reason").cloned());
        assert_eq!(
            reason
                == Some(wefton_foundation::core_error::JsonValue::String(
                    "invalid_effort".into()
                )),
            conflict,
            "{told}: {reason:?}"
        );
    }
}

#[test]
fn the_production_makers_open_with_a_stored_level_and_only_then() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let host = crate::app_entry::host_probe::tests::harness();
    let catalog = serde_json::json!({
        "revision": 1,
        "catalog": [
            {"cli":"copilot","model":"m","cliId":"m","efforts":["low","max"]},
            {"cli":"grok","model":"m","cliId":"m","efforts":["medium"]}
        ],
        "assignments": {"leader": null},
        "agentOverrides": {}
    });
    let JsonValue::Object(fields) = wefton_plugin_rules::manifest::parse_manifest_text(
        &catalog.to_string(),
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap() else {
        unreachable!()
    };
    let _ = JsonNumber::Unsigned(0);
    host.state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields,
            },
        )
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let make = |runtime: &str, level: &str, stored: bool| {
        let mut deps = muse_factory_deps(
            dir.path(),
            Arc::new(DenyHostPort {
                spawns: Arc::new(AtomicUsize::new(0)),
            }),
        );
        deps.levels = stored.then(|| host.state.clone());
        let factories = super::super::runtime_factories::production_factories(deps).unwrap();
        let mut req = request(runtime);
        req.mode = "acp".into();
        req.model = wefton_contracts::wire_model::WireModelId::resolve(
            req.runtime_id.as_str(),
            &[],
            Some("m"),
        );
        req.effort = Some(level.into());
        req.retained_backend = Some(RetainedRuntimeBinding::new_scoped(
            Arc::new(Backend::default()),
            spawn_request(Vec::new()),
            started(),
            Arc::new(RefusedProcess::default()),
        ));
        let factory = factories
            .iter()
            .find(|factory| factory.runtime_id() == runtime)
            .unwrap();
        factory.maker().make(&req).map(|_| ())
    };
    for (runtime, level) in [("xai.grok", "medium"), ("github.copilot", "max")] {
        make(runtime, level, true).unwrap_or_else(|error| panic!("{runtime} {level}: {error:?}"));
        assert!(
            make(runtime, level, false).is_err(),
            "{runtime}: no list, no level"
        );
    }
    assert!(
        make("xai.grok", "max", true).is_err(),
        "only what was found"
    );
}

#[test]
fn generic_acp_maker_answers_effort_switch_from_its_manifest() {
    use wefton_execution_ports::transport::EffortSwitch;
    // Copilot applies a changed effort in the session (`reasoning_effort`),
    // but back to "none given" it cannot reset the server in the session,
    // so that change starts over. Grok is the same: the option is used
    // when its sessions list it.
    let copilot =
        || super::super::runtime_factories::GenericAcpFactory::embedded("github.copilot").maker();
    assert_eq!(
        copilot().effort_switch(Some("high")),
        EffortSwitch::SwitchInSession
    );
    assert_eq!(copilot().effort_switch(None), EffortSwitch::NoSwitch);
    let grok = || super::super::runtime_factories::GenericAcpFactory::embedded("xai.grok").maker();
    assert_eq!(
        grok().effort_switch(Some("high")),
        EffortSwitch::SwitchInSession
    );
    assert_eq!(grok().effort_switch(None), EffortSwitch::NoSwitch);
}

#[test]
fn production_makers_agree_with_the_set_model_routing() {
    use wefton_execution_ports::transport::EffortSwitch;
    // `effort_switch_for_runtime` (the `agent set-model` answer) must say
    // what the production maker for that runtime says. A maker that learns
    // in-session switching must update the routing too.
    let deps = muse_factory_deps(
        tempfile::tempdir().unwrap().path(),
        Arc::new(DenyHostPort {
            spawns: Arc::new(AtomicUsize::new(0)),
        }),
    );
    let factories = super::super::runtime_factories::production_factories(deps).unwrap();
    assert!(!factories.is_empty());
    for factory in &factories {
        let maker = factory.maker();
        for new in [Some("high"), None] {
            let direct = maker.effort_switch(new);
            let routed = super::super::runtime_factories::effort_switch_for_runtime(
                factory.runtime_id(),
                None,
                new,
            );
            assert_eq!(direct, routed, "{} to {new:?}", factory.runtime_id());
            if factory.runtime_id() != "github.copilot" && factory.runtime_id() != "xai.grok" {
                assert_eq!(
                    direct,
                    EffortSwitch::NoSwitch,
                    "{} to {new:?}",
                    factory.runtime_id()
                );
            }
        }
    }
    // The Linux one-shot agy factory answers with the native fallback, and
    // anything unserved stays silent.
    for new in [Some("high"), None] {
        let direct = super::AntigravityFactory.maker().effort_switch(new);
        assert_eq!(direct, EffortSwitch::NoSwitch);
        assert_eq!(
            super::effort_switch_for_runtime("google.agy", None, new),
            EffortSwitch::NoSwitch
        );
        assert_eq!(
            super::effort_switch_for_runtime("unverified.nothing", None, new),
            EffortSwitch::Unknown
        );
        assert_eq!(
            super::effort_switch_for_runtime("something.else", None, new),
            EffortSwitch::Unknown
        );
    }
}

#[test]
fn only_one_generic_acp_factory_registered() {
    // Production composition registers the generic ACP
    // factory for Copilot; the other ACP-capable runtimes keep their
    // existing dedicated factories (no second ACP factory appears).
    let deps = muse_factory_deps(
        tempfile::tempdir().unwrap().path(),
        Arc::new(DenyHostPort {
            spawns: Arc::new(AtomicUsize::new(0)),
        }),
    );
    let factories = super::super::runtime_factories::production_factories(deps).unwrap();
    let ids: Vec<&str> = factories.iter().map(|f| f.runtime_id()).collect();
    assert!(ids.contains(&"github.copilot"), "{ids:?}");
    assert_eq!(ids.iter().filter(|id| **id == "github.copilot").count(), 1);
}

#[test]
fn generic_acp_model_refused_when_manifest_declares_none() {
    // Community-style manifest with models.kind=none: an explicit model
    // must refuse instead of silently sending set_config_option.
    let text = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;
    let manifest = wefton_transports::acp_manifest::parse_manifest(
        text,
        wefton_transports::acp_manifest::ManifestSource::DataDir,
    )
    .unwrap();
    let mut req = open_request("agent-fixture", false);
    req.mode = "acp".into();
    req.runtime_id = "unverified.demo".into();
    req.model = wefton_contracts::wire_model::WireModelId::resolve(
        req.runtime_id.as_str(),
        &[],
        Some("some-model"),
    );
    let err = wefton_transports::acp_driver::acp_session_config(&req, &manifest).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "runtime_model_id_unconfirmed".into()
        ))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn verified_hands_on_host_never_spawns() {
    let mut manifest = wefton_transports::acp_manifest::manifest_for("github.copilot").unwrap();
    manifest.login.linux = "hands_on_host".into();
    let process = Arc::new(RefusedProcess::default());
    let dir = tempfile::tempdir().unwrap();
    let launch = crate::app_entry::runtime_isolated::BubblewrapRuntimeLaunch::new(
        "/usr/bin/bwrap".into(),
        dir.path().into(),
    );
    let error = crate::app_entry::acp_discovery::probe(
        &launch,
        dir.path(),
        &format!("host-{}", "d".repeat(64)),
        dir.path(),
        &dir.path().join("fixture"),
        &manifest,
        &[],
        process.clone(),
    )
    .unwrap_err();
    assert_eq!(process.0.load(Ordering::SeqCst), 0);
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "acp_login_mode_outside_isolation".into()
        ))
    );
}

#[test]
fn launch_environment_uses_effective_settings() {
    let mut request = open_request("agent-fixture", false);
    request.mode = "acp".into();
    request.runtime_id = "unverified.demo".into();
    request.model = wefton_contracts::wire_model::WireModelId::resolve(
        request.runtime_id.as_str(),
        &[],
        Some("m-a"),
    );
    request.effort = Some("low".into());
    let mut manifest = wefton_transports::acp_manifest::manifest_for("github.copilot").unwrap();
    manifest.id = request.runtime_id.clone();
    manifest
        .launch
        .env
        .insert("ACP_CHOICE".into(), "{model}/{effort}".into());
    manifest.effort.levels = vec!["low".into()];
    manifest.effort.apply.kind = "restart_arg".into();
    manifest.launch.args.push("--effort={effort}".into());
    manifest.effort.mapping.insert("low".into(), "l".into());
    let config = wefton_transports::acp_driver::acp_session_config(&request, &manifest).unwrap();
    assert_eq!(config.argv.last().unwrap(), "--effort=l");
    assert_eq!(config.env_literals["ACP_CHOICE"], "m-a/l");
}

#[test]
fn generic_factory_refuses_one_shot_grok() {
    let mut req = request("xai.grok");
    req.mode = "one-shot".into();
    req.retained_backend = Some(RetainedRuntimeBinding::new_scoped(
        Arc::new(Backend::default()),
        spawn_request(Vec::new()),
        started(),
        Arc::new(RefusedProcess::default()),
    ));
    let err = match super::super::runtime_factories::GenericAcpFactory::embedded("xai.grok")
        .maker()
        .make(&req)
    {
        Ok(_) => panic!("one-shot routed to generic ACP"),
        Err(e) => e,
    };
    assert_eq!(
        err.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "acp_mode_required".into()
        ))
    );
}

/// What the answer says is what the launch's own composers put into the
/// program's command and session: every runtime of the signed list, both
/// writing roles, with and without a model and an effort.
#[cfg(target_os = "linux")]
#[test]
fn start_answer_matches_what_the_launch_composes() {
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer,
    };
    use wefton_contracts::runtime_list::aliases::{launch_default_model, launch_requires_effort};
    let registry: serde_json::Value =
        serde_json::from_str(include_str!("../../../../assets/runtimes/registry.json")).unwrap();
    let signed: Vec<String> = registry["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["metadata"]["id"].as_str().unwrap().to_owned())
        .collect();
    let mut launched = std::collections::BTreeSet::new();
    for runtime in &signed {
        let short = runtime.rsplit('.').next().unwrap();
        let listed = launch_default_model(runtime).unwrap_or("listed-model");
        // Every level the runtime's program offers: the launch must
        // take each of them, or the row over-promises and this test
        // fails. Muse and agy levels come from the programs' own
        // `--help` effort lines.
        let offered: &[&str] = match runtime.as_str() {
            "meta.muse" => &[
                "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
            ],
            "google.agy" => &["none", "low", "medium", "high", "xhigh", "max"],
            _ => &["low", "medium", "high"],
        };
        let policy = wefton_feature_ports::models::SpawnModelPolicy {
            catalog: vec![wefton_feature_ports::models::SpawnCatalogEntry {
                model: listed.to_owned(),
                runtime: short.to_owned(),
                cli_id: None,
                efforts: offered.iter().map(|level| (*level).to_owned()).collect(),
                tier: None,
            }],
            assignments: Default::default(),
        };
        let rows = [CatalogRow {
            model: listed.to_owned(),
            cli_id: None,
            efforts: offered.iter().map(|level| (*level).to_owned()).collect(),
            namespace: short.to_owned(),
        }];
        let mut asked: Vec<Option<&str>> = vec![None];
        asked.extend(offered.iter().map(|level| Some(*level)));
        asked.push(Some("bogus"));
        for role in ["worker", "reviewer"] {
            for model in [None, Some(listed), Some("unlisted-model")] {
                for effort in asked.iter().copied() {
                    let label = format!("{runtime} {role} {model:?} {effort:?}");
                    let verdict = answer(&StartQuery {
                        runtime,
                        role,
                        os: "linux",
                        model,
                        effort,
                        network: None,
                        machine: MachineFacts::default(),
                        catalog: &rows,
                        acp: wefton_contracts::acp_live_facts::acp_input_for(
                            "linux", runtime, None, &rows, model,
                        ),
                        agent: None,
                    });
                    if wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime) {
                        let mut manifest =
                            wefton_transports::acp_manifest::manifest_for(runtime).unwrap();
                        // The open applies the stored list to the manifest
                        // before composing, like production does.
                        let stored = wefton_contracts::acp_live_facts::stored_live_efforts(
                            &rows, runtime, model,
                        );
                        if manifest.effort.apply.kind != "none" && !stored.is_empty() {
                            manifest.effort.levels = stored;
                        }
                        let mut request = open_request("agent-table", false);
                        request.mode = "acp".into();
                        request.runtime_id = runtime.clone();
                        // The turn hands the composer the checked wire id
                        // and effort; a refused turn never reaches it.
                        let (wire, sent) = match &verdict {
                            StartAnswer::Launch(launch) => {
                                (launch.wire_id.clone(), effort.map(str::to_owned))
                            }
                            StartAnswer::Refused(_) => {
                                (model.map(str::to_owned), effort.map(str::to_owned))
                            }
                        };
                        request.model = wefton_contracts::wire_model::WireModelId::resolve(
                            runtime,
                            &rows,
                            wire.as_deref(),
                        );
                        request.effort = sent.clone();
                        let composed =
                            wefton_transports::acp_driver::acp_session_config(&request, &manifest);
                        match &verdict {
                            StartAnswer::Launch(_) => {
                                let config = composed.unwrap_or_else(|error| {
                                    panic!("{label}: accepted, launch refuses {error:?}")
                                });
                                assert_eq!(config.model, wire, "{label}");
                                launched.insert(runtime.clone());
                            }
                            // Only the list refuses a model the program's
                            // own command cannot judge.
                            StartAnswer::Refused(refusal)
                                if refusal.reason.starts_with("effort_") =>
                            {
                                assert!(composed.is_err(), "{label}: only the answer refuses");
                            }
                            StartAnswer::Refused(_) => {}
                        }
                    } else if runtime == "meta.muse" {
                        // The launch composes the program's command from
                        // the accepted pair: what the answer says is what
                        // the program gets.
                        if let StartAnswer::Launch(launch) = &verdict {
                            // The launch composes from the checked wire
                            // id, never the display label.
                            let id = wefton_contracts::wire_model::WireModelId::resolve(
                                runtime,
                                &rows,
                                launch.model.as_deref(),
                            );
                            let (model, effort) = wefton_transports::meta_muse::bound_pair(
                                id.as_ref(),
                                launch.effort.as_deref(),
                            );
                            let args = wefton_transports::meta_muse::linux_args(
                                "p",
                                id.as_ref(),
                                launch.effort.as_deref(),
                            );
                            let after = |flag: &str| {
                                args.iter()
                                    .position(|arg| arg == flag)
                                    .and_then(|at| args.get(at + 1).cloned())
                            };
                            assert_eq!(after("--model"), model, "{label}");
                            assert_eq!(
                                after("--reasoning-effort").as_deref(),
                                effort.as_deref(),
                                "{label}"
                            );
                            launched.insert(runtime.clone());
                        }
                    } else if runtime == "google.agy" {
                        // Same composer check for the agy print command:
                        // the accepted pair reaches `--model`/`--effort`,
                        // the default model passes no `--model` flag.
                        if let StartAnswer::Launch(launch) = &verdict {
                            let id = wefton_contracts::wire_model::WireModelId::resolve(
                                runtime,
                                &rows,
                                launch.model.as_deref(),
                            );
                            let args = wefton_transports::antigravity::argv_for(
                                id.as_ref(),
                                launch.effort.as_deref(),
                            );
                            let after = |flag: &str| {
                                let at = args.iter().position(|arg| arg == flag).unwrap();
                                args[at + 1].clone()
                            };
                            match launch.effort.as_deref() {
                                Some(level) => assert_eq!(after("--effort"), level, "{label}"),
                                None => assert!(
                                    !args.iter().any(|arg| arg == "--effort"),
                                    "{label}"
                                ),
                            }
                            match launch.model.as_deref() {
                                None => {
                                    assert!(!args.iter().any(|arg| arg == "--model"), "{label}")
                                }
                                Some(model)
                                    if wefton_transports::antigravity::is_default_model(Some(
                                        model,
                                    )) =>
                                {
                                    assert!(!args.iter().any(|arg| arg == "--model"), "{label}")
                                }
                                Some(model) => assert_eq!(after("--model"), model, "{label}"),
                            }
                            launched.insert(runtime.clone());
                        }
                    } else if runtime == "pi.pi" {
                        // pi's command is fixed and only a stored route
                        // launches; an effort passes through as written.
                        assert!(
                            !wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime),
                            "{label}"
                        );
                        match &verdict {
                            StartAnswer::Launch(launch) => {
                                assert_eq!(
                                    launch.default_model.as_deref(),
                                    Some(listed),
                                    "{label}"
                                );
                                assert_eq!(launch.effort.as_deref(), effort, "{label}");
                                if let Some(named) = model {
                                    assert_eq!(named, listed, "{label}");
                                    assert_eq!(launch.wire_id.as_deref(), Some(named), "{label}");
                                }
                                launched.insert(runtime.clone());
                            }
                            StartAnswer::Refused(refusal) => {
                                let effort_case = refusal.reason.starts_with("effort_")
                                    && (model.is_none() || effort == Some("bogus"));
                                let unknown_case = refusal.reason == "model_unknown"
                                    && model == Some("unlisted-model");
                                assert!(effort_case || unknown_case, "{label}: {}", refusal.reason);
                            }
                        }
                    } else {
                        assert!(launch_requires_effort(runtime), "{label}: no composer");
                        if let (StartAnswer::Launch(launch), Some(model)) = (&verdict, model) {
                            let wire = crate::app_entry::runtime_factories::runtime_model_id(
                                &policy, runtime, "agent_t", model,
                            )
                            .unwrap_or_else(|error| {
                                panic!("{label}: accepted, launch refuses {error:?}")
                            });
                            assert_eq!(launch.wire_id.as_deref(), Some(wire.as_str()), "{label}");
                            launched.insert(runtime.clone());
                        }
                    }
                }
            }
        }
    }
    assert_eq!(
        launched.len(),
        signed.len(),
        "every signed runtime must have a launched row: {launched:?} of {signed:?}"
    );
}
