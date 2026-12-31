#[allow(clippy::too_many_lines)]
fn parse_one(
    value: &Value,
    source: ManifestSource,
    seen: &mut SeenIds,
) -> Result<AcpManifest, ManifestError> {
    const KEYS: &[&str] = &[
        "schema",
        "id",
        "tier",
        "display_name",
        "vendor",
        "legacy_ids",
        "agent_names",
        "launch",
        "login",
        "session",
        "models",
        "effort",
        "usage",
        "isolation",
        "instructions",
        "capabilities",
        "limits",
        "terms",
        "verified",
    ];
    let map = obj(value, KEYS, "")?;
    let schema = small_num(&map["schema"], "schema").map_err(|_| err("bad_type", "schema"))?;
    if schema != 1 {
        return Err(err("bad_schema", "schema"));
    }
    let tier = parse_tier(&map["tier"])?;
    let embedded = source == ManifestSource::Embedded;
    match (tier, source) {
        (Tier::Verified, ManifestSource::Embedded) | (Tier::Community, ManifestSource::DataDir) => {
        }
        _ => return Err(err("tier_source_mismatch", "tier")),
    }
    let id = text(&map["id"], "id")?;
    let id_ok = match tier {
        Tier::Verified => valid_verified_id(&id),
        Tier::Community => valid_community_id(&id),
    };
    if !id_ok {
        return Err(err("bad_id", "id"));
    }
    seen.claim(&id, "id")?;
    let display_name = text(&map["display_name"], "display_name")?;
    let vendor = text(&map["vendor"], "vendor")?;
    let legacy_ids = str_list(&map["legacy_ids"], "legacy_ids")?;
    if legacy_ids.is_empty() {
        return Err(err("bad_type", "legacy_ids"));
    }
    for legacy in &legacy_ids {
        seen.claim(legacy, "legacy_ids")?;
    }
    let agent_names = str_list(&map["agent_names"], "agent_names")?;
    if agent_names.is_empty() {
        return Err(err("bad_type", "agent_names"));
    }
    for name in &agent_names {
        seen.claim(name, "agent_names")?;
    }

    // Manifests stored before `sandboxed_args` existed carry no such key;
    // they stay valid and behave as `null`.
    let launch_keys: &[&str] = if map["launch"]
        .as_object()
        .is_some_and(|launch| launch.contains_key("sandboxed_args"))
    {
        &[
            "command",
            "args",
            "sandboxed_args",
            "env",
            "secret_env",
            "pinned_files",
            "version",
            "acp_protocol_versions",
            "protocol_id",
        ]
    } else {
        &[
            "command",
            "args",
            "env",
            "secret_env",
            "pinned_files",
            "version",
            "acp_protocol_versions",
            "protocol_id",
        ]
    };
    let launch = obj(&map["launch"], launch_keys, "launch")?;
    let command = text(req(launch, "command", "launch")?, "launch.command")?;
    check_placeholders(&command, embedded, "launch.command")?;
    let args = str_list(req(launch, "args", "launch")?, "launch.args")?;
    if planning_mode(&args) {
        return Err(err("planning_mode", "launch.args"));
    }
    let sandboxed_args = match launch.get("sandboxed_args") {
        None => None,
        Some(value) if value.is_null() => None,
        Some(value) => {
            let block = obj(
                value,
                &["insert_at", "args"],
                "launch.sandboxed_args",
            )?;
            let insert_at = small_num(
                req(block, "insert_at", "launch.sandboxed_args")?,
                "launch.sandboxed_args.insert_at",
            )? as usize;
            let sandbox_argv = str_list(
                req(block, "args", "launch.sandboxed_args")?,
                "launch.sandboxed_args.args",
            )?;
            if sandbox_argv.is_empty() {
                return Err(err("bad_type", "launch.sandboxed_args.args"));
            }
            for (i, item) in sandbox_argv.iter().enumerate() {
                if item.is_empty() {
                    return Err(err("bad_type", "launch.sandboxed_args.args"));
                }
                check_placeholders(item, embedded, &format!("launch.sandboxed_args.args[{i}]"))
                    .map_err(|_| {
                        err(
                            "acp_manifest_placeholder_unresolved",
                            &format!("launch.sandboxed_args.args[{i}]"),
                        )
                    })?;
            }
            Some(crate::acp_manifest::SandboxedLaunchArgs {
                insert_at,
                args: sandbox_argv,
            })
        }
    };
    let env_map = req(launch, "env", "launch")?
        .as_object()
        .ok_or_else(|| err("bad_type", "launch.env"))?;
    let mut env = BTreeMap::new();
    for (key, item) in env_map {
        if key.is_empty() {
            return Err(err("bad_type", "launch.env"));
        }
        env.insert(key.clone(), text(item, "launch.env")?);
    }
    let secret_env = str_list(req(launch, "secret_env", "launch")?, "launch.secret_env")?;
    let pinned_files = str_list(
        req(launch, "pinned_files", "launch")?,
        "launch.pinned_files",
    )?;
    if !wefton_contracts::runtime_list::community::valid_pins(
        pinned_files.iter().map(String::as_str),
    ) {
        return Err(err("bad_pinned_file", "launch.pinned_files"));
    }
    // `strict` is optional, so the version object is validated with a
    // key set chosen by its presence (like the login check `kind`).
    let version_value = req(launch, "version", "launch")?;
    let version_keys: &[&str] = if version_value.get("strict").is_some() {
        &["args", "pattern", "supported", "strict"]
    } else {
        &["args", "pattern", "supported"]
    };
    let version = obj(version_value, version_keys, "launch.version")?;
    let version_args = str_list(
        req(version, "args", "launch.version")?,
        "launch.version.args",
    )?;
    let pattern = text(
        req(version, "pattern", "launch.version")?,
        "launch.version.pattern",
    )?;
    if pattern.len() > 128 {
        return Err(err("version_pattern_too_long", "launch.version.pattern"));
    }
    let strict = match version.get("strict") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| err("bad_type", "launch.version.strict"))?,
    };
    let supported = text(
        req(version, "supported", "launch.version")?,
        "launch.version.supported",
    )?;
    if semver::VersionReq::parse(&supported).is_err() {
        return Err(err("bad_version_req", "launch.version.supported"));
    }
    let protocols_value = req(launch, "acp_protocol_versions", "launch")?;
    let protocols = protocols_value
        .as_array()
        .ok_or_else(|| err("bad_type", "launch.acp_protocol_versions"))?
        .iter()
        .map(|item| small_num(item, "launch.acp_protocol_versions"))
        .collect::<Result<Vec<u32>, ManifestError>>()?;
    if !protocols.contains(&acp_protocol_version()) {
        return Err(err(
            "protocol_version_mismatch",
            "launch.acp_protocol_versions",
        ));
    }
    let protocol_id = maybe_text(req(launch, "protocol_id", "launch")?, "launch.protocol_id")?;
    for (i, item) in args.iter().enumerate() {
        check_placeholders(item, embedded, &format!("launch.args[{i}]")).map_err(|_| {
            err(
                "acp_manifest_placeholder_unresolved",
                &format!("launch.args[{i}]"),
            )
        })?;
    }
    for (k, item) in &env {
        let field = format!("launch.env.{k}");
        check_placeholders(item, embedded, &field)
            .map_err(|_| err("acp_manifest_placeholder_unresolved", &field))?;
    }
    for item in env.values() {
        if looks_like_secret(item) {
            return Err(err("secret_in_env", "launch.env"));
        }
    }

    let login = obj(
        &map["login"],
        &["linux", "windows", "check", "hint"],
        "login",
    )?;
    let (linux, linux_dir, linux_env) =
        parse_login_os(req(login, "linux", "login")?, "login.linux", tier)?;
    let (windows, windows_dir, windows_env) =
        parse_login_os(req(login, "windows", "login")?, "login.windows", tier)?;
    // `kind` is optional, so the check object is validated
    // manually instead of with the exact-keys `obj` helper.
    let check = req(login, "check", "login")?
        .as_object()
        .ok_or_else(|| err("bad_type", "login.check"))?;
    if let Some(unknown) = check
        .keys()
        .find(|k| !["command", "args", "kind"].contains(&k.as_str()))
    {
        return Err(err("unknown_field", &key_path("login.check", unknown)));
    }
    let check_command = text(req(check, "command", "login.check")?, "login.check.command")?;
    let check_args = str_list(req(check, "args", "login.check")?, "login.check.args")?;
    let check_kind = match check.get("kind") {
        Some(v) => text(v, "login.check.kind")?,
        None => "command".to_owned(),
    };
    if !matches!(
        check_kind.as_str(),
        "command" | "file_exists" | "env_present" | "acp_auth"
    ) {
        return Err(err("bad_login", "login.check.kind"));
    }
    if (check_kind == "file_exists"
        && (check_command.is_empty()
            || check_command.contains(['\\', '\0', ':'])
            || check_command
                .split('/')
                .any(|p| matches!(p, "" | "." | ".."))))
        || (check_kind == "env_present"
            && (check_command.is_empty()
                || !check_command
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')))
    {
        return Err(err("bad_login", "login.check.command"));
    }
    check_placeholders(&check_command, embedded, "login.check")?;
    for item in &check_args {
        check_placeholders(item, embedded, "login.check")?;
    }
    let hint = text(req(login, "hint", "login")?, "login.hint")?;
    check_placeholders(&hint, embedded, "login.hint")?;

    let session = obj(
        &map["session"],
        &["second_prompt", "steer", "resume"],
        "session",
    )?;
    let second_prompt = text(
        req(session, "second_prompt", "session")?,
        "session.second_prompt",
    )?;
    if !matches!(second_prompt.as_str(), "queue" | "replace" | "merge") {
        return Err(err("bad_session", "session"));
    }
    let steer = text(req(session, "steer", "session")?, "session.steer")?;
    let resume = text(req(session, "resume", "session")?, "session.resume")?;
    if !matches!(resume.as_str(), "none" | "session_file" | "server") {
        return Err(err("bad_session", "session"));
    }

    let models = obj(
        &map["models"],
        if map["models"].get("discover").is_some() {
            &["kind", "key", "discover"]
        } else {
            &["kind", "key"]
        },
        "models",
    )?;
    let mut ids = vec![];
    let mut parser = None;
    let mut parser_args = vec![];
    let discover = match models.get("discover") {
        None => "acp_session".into(),
        Some(Value::String(s)) if s == "acp_session" || s == "session" => s.clone(),
        Some(d) => {
            let fields = obj(
                d,
                if d["kind"] == "parser" {
                    if d.get("args").is_some() {
                        &["kind", "parser", "args"]
                    } else {
                        &["kind", "parser"]
                    }
                } else if d["kind"] == "static" {
                    if d.get("default").is_some() {
                        &["kind", "ids", "default"]
                    } else {
                        &["kind", "ids"]
                    }
                } else {
                    &["kind"]
                },
                "models.discover",
            )?;
            let kind = text(req(fields, "kind", "models")?, "models.discover.kind")?;
            if kind == "parser" {
                let name = text(&fields["parser"], "models.discover.parser")?;
                if name.trim().is_empty() {
                    return Err(err("bad_models", "models.discover.parser"));
                }
                parser = Some(name);
                parser_args = match fields.get("args") {
                    Some(args) => str_list(args, "models.discover.args")?,
                    None => vec!["models".into()],
                };
            } else if kind == "static" {
                ids = str_list(req(fields, "ids", "models")?, "models.discover.ids")?;
                if ids.is_empty()
                    || ids
                        .iter()
                        .any(|id| id.trim().is_empty() || id.chars().any(char::is_control))
                {
                    return Err(err("bad_models", "models.discover"));
                }
                if let Some(default) = fields.get("default") {
                    let index = ids
                        .iter()
                        .position(|id| Some(id.as_str()) == default.as_str())
                        .ok_or_else(|| err("bad_models", "models.discover.default"))?;
                    ids[..=index].rotate_right(1);
                }
            } else if kind != "acp_session" || fields.len() != 1 {
                return Err(err("bad_models", "models.discover"));
            }
            kind
        }
    };
    let models_kind = text(req(models, "kind", "models")?, "models.kind")?;
    let models_key = maybe_text(req(models, "key", "models")?, "models.key")?;
    if !matches!(
        (models_kind.as_str(), &models_key),
        ("set_config_option", Some(_)) | ("set_model" | "none", None)
    ) {
        return Err(err("bad_models", "models"));
    }

    let effort = obj(&map["effort"], &["apply", "levels"], "effort")?;
    let apply = obj(
        req(effort, "apply", "effort")?,
        &["kind", "key"],
        "effort.apply",
    )?;
    let apply_kind = text(req(apply, "kind", "effort.apply")?, "effort.apply.kind")?;
    let apply_key = maybe_text(req(apply, "key", "effort.apply")?, "effort.apply.key")?;
    if !matches!(
        (apply_kind.as_str(), &apply_key),
        ("set_config_option" | "model_setting", Some(_)) | ("restart_arg", None) | ("mode", None) | ("none", None)
    ) {
        return Err(err("bad_effort", "effort"));
    }
    let values = req(effort, "levels", "effort")?;
    let mut mapping = BTreeMap::new();
    let levels = if let Some(map) = values.as_object() {
        for (key, value) in map {
            let v = text(value, "effort.levels")?;
            if key.is_empty() || v.is_empty() || v.contains(['{', '}']) {
                return Err(err("bad_effort", "effort.levels"));
            }
            mapping.insert(key.clone(), v);
        }
        mapping.keys().cloned().collect()
    } else {
        str_list(values, "effort.levels")?
    };

    let usage = obj(&map["usage"], &["turn", "quota"], "usage")?;
    let turn = str_list(req(usage, "turn", "usage")?, "usage.turn")?;
    let quota = str_list(req(usage, "quota", "usage")?, "usage.quota")?;

    let isolation_map = map["isolation"]
        .as_object()
        .ok_or_else(|| err("bad_type", "isolation"))?;
    for k in isolation_map.keys() {
        if !["mode", "extra_write", "network", "nested_sandbox"].contains(&k.as_str()) {
            return Err(err("unknown_field", &format!("isolation.{k}")));
        }
    }
    let isolation_mode = text(req(isolation_map, "mode", "isolation")?, "isolation.mode")?;
    let extra_write = match isolation_map.get("extra_write") {
        Some(v) => str_list(v, "isolation.extra_write")?,
        None => Vec::new(),
    };
    for item in &extra_write {
        if !(item == "{state_dir}" || item.starts_with("{state_dir}/"))
            || item.split('/').any(|c| c == "..")
        {
            return Err(err("extra_write_outside_state", "isolation.extra_write"));
        }
    }
    let (network_kind, network_hosts) = match isolation_map.get("network") {
        None => ("default".to_owned(), Vec::new()),
        Some(v) => {
            let nm = v
                .as_object()
                .ok_or_else(|| err("bad_type", "isolation.network"))?;
            let kind = text(
                req(nm, "kind", "isolation.network")?,
                "isolation.network.kind",
            )?;
            if !matches!(kind.as_str(), "default" | "allowlist") {
                return Err(err("bad_network_kind", "isolation.network.kind"));
            }
            let hosts = match nm.get("hosts") {
                Some(h) => str_list(h, "isolation.network.hosts")?,
                None => Vec::new(),
            };
            for h in &hosts {
                if !is_dns_hostname(h) {
                    return Err(err("bad_network_host", "isolation.network.hosts"));
                }
            }
            (kind, hosts)
        }
    };
    let nested_sandbox = match isolation_map.get("nested_sandbox") {
        Some(v) => Some(text(v, "isolation.nested_sandbox")?),
        None => None,
    };
    if let Some(ns) = &nested_sandbox
        && !matches!(ns.as_str(), "disabled-for-run" | "kept")
    {
        return Err(err("bad_nested_sandbox", "isolation.nested_sandbox"));
    }

    let (instructions, instructions_files, instructions_space_file) = match &map["instructions"] {
        serde_json::Value::String(text) => {
            check_placeholders(text, embedded, "instructions")?;
            (text.clone(), Vec::new(), None)
        }
        serde_json::Value::Object(_) => {
            let im = obj(
                &map["instructions"],
                &["project_files", "space_file"],
                "instructions",
            )?;
            let files = str_list(
                req(im, "project_files", "instructions")?,
                "instructions.project_files",
            )?;
            let space = maybe_text(
                req(im, "space_file", "instructions")?,
                "instructions.space_file",
            )?;
            (String::new(), files, space)
        }
        _ => return Err(err("bad_type", "instructions")),
    };

    let capabilities = obj(&map["capabilities"], &["mcp", "resume"], "capabilities")?;
    let mcp = text(
        req(capabilities, "mcp", "capabilities")?,
        "capabilities.mcp",
    )?;
    if !matches!(mcp.as_str(), "stdio" | "http" | "none") {
        return Err(err("bad_capabilities", "capabilities"));
    }
    let capabilities_resume = flag(
        req(capabilities, "resume", "capabilities")?,
        "capabilities.resume",
    )?;
    if capabilities_resume && resume == "none" {
        return Err(err("capability_conflict", "capabilities"));
    }

    let limits = obj(
        &map["limits"],
        &["allow_network", "allow_host_exec"],
        "limits",
    )?;
    let allow_network = flag(
        req(limits, "allow_network", "limits")?,
        "limits.allow_network",
    )?;
    let allow_host_exec = flag(
        req(limits, "allow_host_exec", "limits")?,
        "limits.allow_host_exec",
    )?;
    if tier == Tier::Community && (allow_network || allow_host_exec) {
        return Err(err("community_violation", "limits"));
    }

    let terms = maybe_text(&map["terms"], "terms")?;
    match (tier, &terms) {
        (Tier::Verified, Some(_)) => {}
        (Tier::Verified, None) => return Err(err("missing_terms", "terms")),
        (Tier::Community, None) => {}
        (Tier::Community, Some(_)) => return Err(err("unexpected_terms", "terms")),
    }
    match (tier, &protocol_id) {
        (Tier::Verified, Some(_)) => {}
        (Tier::Verified, None) => {
            return Err(err("missing_protocol_id", "launch.protocol_id"));
        }
        (Tier::Community, None) => {}
        (Tier::Community, Some(_)) => {
            return Err(err("unexpected_protocol_id", "launch.protocol_id"));
        }
    }
    if !map["verified"].is_null() {
        return Err(err("unexpected_verified", "verified"));
    }

    let manifest = AcpManifest {
        schema,
        id,
        tier,
        display_name,
        vendor,
        legacy_ids,
        agent_names,
        launch: Launch {
            command,
            args,
            sandboxed_args,
            env,
            secret_env,
            pinned_files,
            version: VersionProbe {
                args: version_args,
                pattern,
                supported,
                strict,
            },
            acp_protocol_versions: protocols,
            protocol_id,
        },
        login: Login {
            linux,
            windows,
            linux_dir,
            windows_dir,
            linux_env,
            windows_env,
            check: LoginCheck {
                command: check_command,
                args: check_args,
                kind: check_kind,
            },
            hint,
        },
        session: Session {
            second_prompt,
            steer,
            resume,
        },
        models: ModelSpec {
            discover,
            parser,
            parser_args,
            ids,
            kind: models_kind,
            key: models_key,
        },
        effort: EffortSpec {
            apply: EffortApply {
                kind: apply_kind,
                key: apply_key,
            },
            mapping,
            levels,
        },
        usage: Usage { turn, quota },
        isolation: Isolation {
            mode: isolation_mode,
            extra_write,
            network_kind,
            network_hosts,
            nested_sandbox,
        },
        instructions,
        instructions_files,
        instructions_space_file,
        capabilities: Capabilities {
            mcp,
            resume: capabilities_resume,
        },
        limits: Limits {
            allow_network,
            allow_host_exec,
        },
        terms,
        verified: None,
    };
    launch::validate_templates(&manifest)?;
    Ok(manifest)
}
