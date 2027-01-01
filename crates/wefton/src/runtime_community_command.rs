//! `wefton runtime community add|list|login|remove` handler.

use std::io::Write;
use std::path::Path;
use wefton_contracts::runtime_list::community::{
    COMMUNITY_CONSENT, COMMUNITY_CONSENT_ZH_TW, network_confirmed,
};

use crate::app_entry::runtime_launch::{executable, index, load_admission, refusal};
use sha2::{Digest, Sha256};
use wefton_cli::cli_output::ExitCode;
use wefton_contracts::runtime_list::community::CommunityAdmissionRecord;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_transports::acp_manifest::publication::{Publication, atomic_write};
use wefton_transports::acp_manifest::{CommunityAddInputs, community_add_check, community_warning};

fn failure(reason: &'static str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))]
            .into_iter()
            .collect(),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Drop terminal escape sequences (CSI `ESC [ ...`, OSC `ESC ] ...`)
/// so a colored probe failure stays readable in the error detail.
fn strip_ansi_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: parameters and intermediates, then a final byte.
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            // OSC: terminated by BEL or ST (ESC \).
            Some(']') => {
                let mut prev = '\0';
                for c in chars.by_ref() {
                    if c == '\x07' || (prev == '\x1b' && c == '\\') {
                        break;
                    }
                    prev = c;
                }
            }
            // Any other escape: drop the ESC and the next char.
            Some(_) | None => {}
        }
    }
    out
}

fn probe_stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let stripped = strip_ansi_escapes(&text);
    let mut lines: Vec<&str> = stripped.lines().collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let skip = lines.len().saturating_sub(4);
    let joined = lines[skip..].join("\n");
    // Keep the TAIL (most recent output): take the last 512 chars on a char
    // boundary first, then sanitize without further cutting.
    let tail = if joined.chars().count() > 512 {
        let skip_chars = joined.chars().count() - 512;
        joined.chars().skip(skip_chars).collect::<String>()
    } else {
        joined
    };
    let held = wefton_foundation::redact::held_value_registry();
    wefton_contracts::outside_text::OutsideText::new(tail).plain_for_person(
        &held,
        wefton_contracts::outside_text::PersonStyle::MultiLine,
        usize::MAX,
    )
}

fn version_probe_failure(exit_code: Option<i32>, stderr: &[u8]) -> WeftonError {
    let tail = probe_stderr_tail(stderr);
    let code = exit_code.map(|code| code.to_string());
    let code_zh = code.as_deref().unwrap_or("不明");
    let code = code.as_deref().unwrap_or("unknown");
    let (en, zh) = if tail.is_empty() {
        (
            format!("version command failed (exit {code})"),
            format!("版本命令失敗（結束碼 {code_zh}）"),
        )
    } else {
        (
            format!("version command failed (exit {code}): {tail}"),
            format!("版本命令失敗（結束碼 {code_zh}）：{tail}"),
        )
    };
    let mut err = failure("runtime_version_unsupported", &en, &zh);
    if let Some(code) = exit_code {
        err.details.insert(
            "exit_code".to_string(),
            JsonValue::Number(JsonNumber::from_i64(i64::from(code))),
        );
    }
    if !tail.is_empty() {
        err.details
            .insert("stderr_tail".to_string(), JsonValue::String(tail));
    }
    err
}

/// One audit line per successful community add/remove.
fn append_audit(data_dir: &Path, action: &str, runtime_id: &str) -> Result<(), WeftonError> {
    let line = serde_json::json!({
        "action": action,
        "runtime_id": runtime_id,
        "runtime_tier": "community",
    })
    .to_string();
    let path = data_dir.join("community-audit.jsonl");
    let mut text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return Err(publication_error()),
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    atomic_write(&path, text.as_bytes())
        .map_err(|_| failure("io_error", "cannot write audit record", "無法寫入稽核紀錄"))
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

/// Core logic, separated from GlobalContext for testing.
/// `args` starts at `community` (argv[1..] after the `runtime` group).
pub fn run_community(args: &[String], data_dir: &Path) -> Result<String, WeftonError> {
    // An unknown flag is a usage error on every subcommand,
    // never a silent list (golden `invalid` case).
    const KNOWN_FLAGS: &[&str] = &[
        "--data-dir",
        "--project",
        "--actor",
        "--json",
        "--human",
        "--manifest",
        "--runtime-binary",
        "--pin-sha256",
        "--accept-unverified",
        "--runtime",
    ];
    if args
        .iter()
        .any(|a| a.starts_with("--") && !KNOWN_FLAGS.contains(&a.as_str()))
    {
        return Err(failure(
            "usage_error",
            "Use runtime community add|list|login|remove",
            "請使用 runtime community add|list|login|remove",
        ));
    }
    // First non-flag word after `community` is the subcommand; global
    // flags such as --data-dir (with its value) may sit in that slot.
    const GLOBAL_VALUE_FLAGS: &[&str] = &["--data-dir", "--project", "--actor"];
    const GLOBAL_SWITCHES: &[&str] = &["--json", "--human"];
    let mut rest = args.iter().skip(1);
    let sub = loop {
        match rest.next() {
            None => break "",
            Some(word) if GLOBAL_VALUE_FLAGS.contains(&word.as_str()) => {
                rest.next();
            }
            Some(word) if GLOBAL_SWITCHES.contains(&word.as_str()) => {}
            // An unknown flag is a usage error, never a silent list.
            Some(word) if word.starts_with('-') => break "\u{1}invalid",
            Some(word) => break word.as_str(),
        }
    };
    match sub {
        // Bare `runtime community` lists, like other group commands.
        "" | "list" => {
            let mut records = vec![];
            let mut errors = vec![];
            for id in index(data_dir).map_err(refusal)?.into_keys() {
                match load_admission(data_dir, &id) {
                    Ok(checked) => records.push(checked.record),
                    Err(error) => errors.push((id, error)),
                }
            }
            if records.is_empty()
                && errors.len() == 1
                && let Some((_, error)) = errors.pop()
            {
                return Err(refusal(error));
            }
            let (warn_en, warn_zh) = community_warning();
            if args.iter().any(|a| a == "--json") {
                let mut items: Vec<serde_json::Value> = records
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "runtime_id": r.runtime_id,
                            "executable_sha256_prefix": r.executable_sha256.chars().take(12).collect::<String>(),
                            "agent_name": r.agent_name,
                            "runtime_tier": "community",
                            "admission": "community",
                            "runtime_admission": "community",
                            "version": r.version,
                            "actor": r.actor,
                            "admitted_at": r.admitted_at,
                            "warning_en": warn_en,
                            "warning_zh_tw": warn_zh,
                            "network": if network_confirmed(r) { "project" } else { "none" },
                        })
                    })
                    .collect();
                items.extend(errors.into_iter().map(|(id, e)| {
                    serde_json::json!({
                        "runtime_id":id,"reason":e.reason,"ready":false,
                        "runtime_tier":"community","warning_en":warn_en,"warning_zh_tw":warn_zh
                    })
                }));
                return Ok(serde_json::to_string(&items).unwrap_or_default());
            }
            let held = wefton_foundation::redact::held_value_registry();
            let plain = |value: &str| {
                wefton_contracts::outside_text::OutsideText::new(value).plain_for_person(
                    &held,
                    wefton_contracts::outside_text::PersonStyle::OneLine,
                    200,
                )
            };
            let mut out = String::new();
            for r in &records {
                let prefix: String = r.executable_sha256.chars().take(12).collect();
                out.push_str(&format!(
                    "{} (community / unverified / 社群（未驗證）) sha256:{}… version {} admitted {} network: {} / 網路：{} {warn_en} / {warn_zh}\n",
                    plain(&r.runtime_id),
                    prefix,
                    plain(&r.version),
                    plain(&r.admitted_at),
                    if network_confirmed(r) { "project" } else { "none (not confirmed)" },
                    if network_confirmed(r) { "依專案" } else { "無（尚未確認）" }
                ));
            }
            for (id, error) in errors {
                out.push_str(&format!(
                    "{} (community / unverified / 社群（未驗證）) unavailable / 無法使用 [{}]\n",
                    plain(&id),
                    plain(error.reason)
                ));
            }
            if out.is_empty() {
                out.push_str("no community (unverified) runtimes / 沒有社群（未驗證）執行環境\n");
            }
            Ok(out)
        }
        _ => Err(failure(
            "usage_error",
            "Use runtime community add|list|login|remove",
            "請使用 runtime community add|list|login|remove",
        )),
    }
}

fn op_of(args: &[String]) -> &str {
    const GLOBAL_VALUE_FLAGS: &[&str] = &["--data-dir", "--project", "--actor"];
    const GLOBAL_SWITCHES: &[&str] = &["--json", "--human"];
    let mut rest = args.iter().skip(2);
    loop {
        match rest.next() {
            None => return "",
            Some(word) if GLOBAL_VALUE_FLAGS.contains(&word.as_str()) => {
                rest.next();
            }
            Some(word) if GLOBAL_SWITCHES.contains(&word.as_str()) => {}
            Some(word) if word.starts_with('-') => return "\u{1}invalid",
            Some(word) => return word.as_str(),
        }
    }
}

#[path = "runtime_community_login.rs"]
mod login;

#[path = "runtime_community_probe.rs"]
mod probe;
use probe::{EXCLUDED_AGENT_NAMES, sync_registry, verified_reservation};

struct ProbedIdentity {
    version: String,
    agent_name: String,
    models: Vec<String>,
    protocol_version: u32,
}

/// All prechecks (consent, pin, reserved ids/hashes,
/// excluded names, actor, pinned files) run before any candidate code,
/// then version + initialize probes run on the exact pinned binary
/// inside Bubblewrap, and only then are store, audit and registry
/// written (with rollback if a later write fails).
fn run_add(args: &[String], context: &GlobalContext) -> Result<String, WeftonError> {
    run_add_with(args, context, Path::new("/usr/bin/bwrap"))
}
fn effective_list(
    context: &GlobalContext,
) -> Result<
    (
        crate::app_entry::runtime_fetch::RuntimeListInputs,
        wefton_contracts::runtime_list::document::ListDocument,
    ),
    WeftonError,
> {
    // Read-only preflight: verified reservation comes from the EFFECTIVE
    // verified list (floor merged with the verified cache, loaded from
    // disk without opening a writable service). Any load error refuses.

    let inputs = crate::app_entry::runtime_fetch::RuntimeListInputs::try_production(
        std::sync::Arc::new(crate::app_entry::runtime_fetch::NoFetch),
    )?;
    let loaded = crate::app_entry::runtime_fetch::load_trusted_list_from_disk(
        &inputs,
        &context.data_dir,
        std::time::SystemTime::now(),
        None,
        std::time::Instant::now() + std::time::Duration::from_secs(5),
    )
    .map_err(|e| failure("community_reserved_runtime", &e.message, ""))?;
    if loaded.source == wefton_contracts::runtime_list::refresh::ListSource::Rejected {
        return Err(failure(
            "community_reserved_runtime",
            "verified runtime list was rejected",
            "已驗證 runtime 清單被拒絕",
        ));
    }
    Ok((inputs, loaded.merged))
}

fn run_add_with(
    args: &[String],
    context: &GlobalContext,
    launcher: &Path,
) -> Result<String, WeftonError> {
    let manifest_path = flag(args, "--manifest")
        .ok_or_else(|| failure("usage_error", "--manifest is required", "需要 --manifest"))?;
    let binary_path = flag(args, "--runtime-binary").ok_or_else(|| {
        failure(
            "usage_error",
            "--runtime-binary is required",
            "需要 --runtime-binary",
        )
    })?;
    let given = flag(args, "--actor").or_else(|| context.actor.clone());
    let actor = given
        .clone()
        .filter(|a| {
            wefton_cli::cli_context::outside_sandbox()
                && a.starts_with("human:")
                && a.len() > "human:".len()
        })
        .ok_or_else(|| {
            if given
                .as_deref()
                .is_some_and(|a| a.starts_with("model:") && a.len() > "model:".len())
            {
                let add = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "runtime",
                    "community",
                    "add",
                ])
                .flag("manifest", &manifest_path)
                .flag("runtime-binary", &binary_path)
                .flag_raw("actor", "human:<name>");
                let add_zh = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "runtime",
                    "community",
                    "add",
                ])
                .flag("manifest", &manifest_path)
                .flag("runtime-binary", &binary_path)
                .flag_raw("actor", "human:<名稱>");
                return failure(
                    "community_add_actor_required",
                    &format!(
                        "only a person can add a community runtime: run `{add}` as the person"
                    ),
                    &format!("只有本人可以新增社群執行環境：請以本人身分執行 `{add_zh}`"),
                );
            }
            failure(
                "usage_error",
                "--actor human:<name> is required",
                "需要 --actor human:<名稱>",
            )
        })?;
    // Unknown flags refuse once the required flags are present (the
    // golden invalid probe, which omits them, keeps its first error).
    const KNOWN_FLAGS: &[&str] = &[
        "--data-dir",
        "--project",
        "--actor",
        "--json",
        "--human",
        "--manifest",
        "--runtime-binary",
        "--pin-sha256",
        "--accept-unverified",
        "--runtime",
    ];
    if args
        .iter()
        .any(|a| a.starts_with("--") && !KNOWN_FLAGS.contains(&a.as_str()))
    {
        return Err(failure(
            "usage_error",
            "Use runtime community add|list|login|remove",
            "請使用 runtime community add|list|login|remove",
        ));
    }
    // The confirmation is a person's: nothing an agent runs can give
    // it. The one person question decides — not the shape of the
    // actor — so a made-up `human:<name>` over MCP, a channel, a
    // binding, or a sandbox never admits an unverified program.
    let actor =
        match wefton_cli::person::admit_person(Some(&actor), context.data_source == "worker-cli") {
            Ok(person) => person.actor().to_owned(),
            Err(wefton_cli::person::PersonRefused::InvalidClaim) => {
                return Err(failure(
                    "usage_error",
                    "--actor human:<name> is required",
                    "需要 --actor human:<名稱>",
                ));
            }
            Err(_) => {
                return Err(failure(
                    "human_required",
                    "only a person can add a community runtime; ask them to run this command",
                    "只有本人可以加入社群執行環境；請本人執行這個指令",
                ));
            }
        };
    if !args.iter().any(|a| a == "--accept-unverified") {
        return Err(failure(
            "community_accept_required",
            &format!(
                "{COMMUNITY_CONSENT} To confirm this, run the same command with --accept-unverified"
            ),
            &format!("{COMMUNITY_CONSENT_ZH_TW}確認請以相同指令加上 --accept-unverified 執行"),
        ));
    }
    let pin = flag(args, "--pin-sha256").unwrap_or_default();
    let manifest_text = std::fs::read_to_string(&manifest_path)
        .map_err(|_| failure("usage_error", "cannot read manifest", "無法讀取 manifest"))?;
    if !Path::new(&binary_path).is_file() {
        return Err(failure(
            "usage_error",
            "cannot read runtime binary",
            "無法讀取執行檔",
        ));
    }
    let binary = std::fs::read(Path::new(&binary_path)).map_err(|_| {
        failure(
            "usage_error",
            "cannot read runtime binary",
            "無法讀取執行檔",
        )
    })?;
    let executable_sha256 = sha256_hex(&binary);
    let (_, effective) = effective_list(context)?;
    let (signed_ids, mut signed_hashes) = verified_reservation(&effective);
    let embedded = wefton_transports::acp_manifest::embedded_manifests();
    let mut excluded_agent_names: Vec<String> = embedded
        .iter()
        .flat_map(|m| m.agent_names.iter().cloned())
        .collect();
    for name in EXCLUDED_AGENT_NAMES {
        if !excluded_agent_names.iter().any(|n| n == name) {
            excluded_agent_names.push(name.to_string());
        }
    }
    let manifest = community_add_check(&CommunityAddInputs {
        manifest_text: manifest_text.clone(),
        accept_unverified: args.iter().any(|a| a == "--accept-unverified"),
        pin_matches: !pin.is_empty() && pin == executable_sha256,
        signed_ids,
        signed_hashes: signed_hashes.clone(),
        executable_sha256: executable_sha256.clone(),
        excluded_agent_names: excluded_agent_names.clone(),
        actual_executable_name: Path::new(&binary_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    })
    .map_err(|e| failure(e.reason, &e.to_string(), ""))?;
    signed_hashes.clear();
    let parser = manifest
        .models
        .parser
        .as_deref()
        .map(wefton_models::models_catalog::discovery_parser)
        .transpose()?;
    let home = std::env::home_dir().ok_or_else(|| {
        failure(
            "community_login_reserved",
            "home unavailable",
            "找不到家目錄",
        )
    })?;
    crate::app_entry::community_login::validate(&context.data_dir, &manifest, &home)
        .map_err(refusal)?;
    let canonical = std::fs::canonicalize(&binary_path).map_err(|_| publication_error())?;
    if canonical != Path::new(&binary_path) || !executable(&canonical) {
        return Err(failure(
            "runtime_binary_changed",
            "use the canonical executable path",
            "請使用執行檔的實際路徑",
        ));
    }
    let scratch_dir = tempfile::tempdir().map_err(|_| publication_error())?;
    let scratch = scratch_dir.path().to_owned();
    let snapshot = scratch.join("candidate");
    std::fs::write(&snapshot, &binary).map_err(|_| publication_error())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&snapshot, std::fs::Permissions::from_mode(0o500))
            .map_err(|_| publication_error())?;
    }
    // Pinned files are hashed from beside the pinned binary, before probing.
    let binary_dir = Path::new(&binary_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let mut pinned_files: Vec<(String, String)> = Vec::new();
    for rel in &manifest.launch.pinned_files {
        let path = binary_dir.join(rel);
        if path.canonicalize().as_ref().ok() != Some(&path) || !path.is_file() {
            return Err(failure(
                "runtime_binary_changed",
                "pin path is not canonical",
                "釘選路徑不是實際路徑",
            ));
        }
        let bytes = std::fs::read(binary_dir.join(rel))
            .map_err(|_| failure("usage_error", "cannot read pinned file", "無法讀取釘選檔案"))?;
        let dest = scratch.join(rel);
        if dest == snapshot {
            return Err(publication_error());
        }
        std::fs::create_dir_all(dest.parent().unwrap())
            .and_then(|_| std::fs::write(dest, &bytes))
            .map_err(|_| publication_error())?;
        pinned_files.push((rel.clone(), sha256_hex(&bytes)));
    }
    let install = wefton_host_state::run_locks::install_for_digest(&executable_sha256)
        .ok_or_else(publication_error)?;
    let probed = (|| -> Result<ProbedIdentity, WeftonError> {
        use crate::app_entry::runtime_isolated::BubblewrapRuntimeLaunch;
        use wefton_isolation_backends::run_lease_sync::{InstalledStart, start_installed};
        let isolation = BubblewrapRuntimeLaunch::new(launcher.into(), scratch.clone());
        // The add probes start the installed program, so they run under
        // the install's shared lock, like every entry.
        let _start_guard = start_installed(&InstalledStart {
            data_dir: context.data_dir.clone(),
            runtime: manifest.id.clone(),
            install: install.clone(),
        })
        .map_err(|_| {
            wefton_host_state::run_locks::install_busy_sentence(
                &manifest.id,
                &install,
                wefton_host_state::run_locks::BusySide::SharedTaker,
                &{
                    let mut echo = wefton_foundation::next_command::PrintedCommand::wefton(&[]);
                    for word in args {
                        echo = echo.arg(word);
                    }
                    echo.to_string()
                },
            )
        })?;
        let pins = &manifest.launch.pinned_files;
        for env in [
            &manifest.launch.env,
            &manifest.login.linux_env,
            &manifest.login.windows_env,
        ] {
            wefton_contracts::child_env::validate_child_env(env)?;
        }
        if !manifest.launch.secret_env.is_empty() {
            return Err(failure(
                "community_env_reserved",
                "A community probe cannot request host secrets",
                "社群探測無法要求主機密鑰",
            ));
        }
        let probe_env = wefton_transports::acp_manifest::discovery_env(&manifest)
            .map_err(|e| failure(e.reason, &e.to_string(), ""))?;
        let version_cmd = isolation.community_command(
            &snapshot,
            pins,
            &probe_env,
            &manifest.launch.version.args,
            &_start_guard,
        )?;
        let probed = BubblewrapRuntimeLaunch::run_detailed_locked(
            &context.data_dir,
            &manifest.id,
            &install,
            version_cmd,
            None,
            std::time::Duration::from_secs(5),
        )
        .map_err(|reason| failure(reason, "cannot run isolated probe", "無法執行隔離探測"))?;
        if probed.exit_code != Some(0) {
            return Err(version_probe_failure(probed.exit_code, &probed.stderr));
        }
        let version_out = String::from_utf8_lossy(&probed.stdout);
        // The version is read with launch.version.pattern applied;
        // a pattern with no match refuses the add before any write.
        let version = wefton_transports::acp_manifest::extract_version(
            &manifest.launch.version.pattern,
            &version_out,
        )
        .ok_or_else(|| {
            failure(
                "runtime_version_unsupported",
                "probed version does not match the manifest pattern",
                "探測到的版本不符合 manifest 樣式",
            )
        })?;
        wefton_transports::acp_manifest::version_supported(&manifest, &version)
            .map_err(|e| failure(e.reason, &e.to_string(), ""))?;
        let missing = || {
            failure(
                "runtime_model_id_unconfirmed",
                "No usable model was advertised",
                "未列出可用的模型",
            )
        };
        let via_parser = parser.is_some();
        let parsed: Vec<String> = if let Some(parser) = parser {
            use wefton_models::models_catalog::parse_discovery;
            let cmd = isolation.community_command(
                &snapshot,
                pins,
                &probe_env,
                &manifest.models.parser_args,
                &_start_guard,
            )?;
            let (ok, stdout) = BubblewrapRuntimeLaunch::run_locked(
                &context.data_dir,
                &manifest.id,
                &install,
                cmd,
                None,
                std::time::Duration::from_secs(5),
            )
            .map_err(|_| missing())?;
            if !ok {
                return Err(missing());
            }
            parse_discovery(
                parser,
                std::str::from_utf8(&stdout).map_err(|_| missing())?,
                &manifest.id,
            )
            .map_err(|_| missing())?
            .into_iter()
            .map(|row| row.cli_id)
            .collect()
        } else {
            Vec::new()
        };
        if via_parser && parsed.is_empty() {
            return Err(missing());
        }
        let (name, load_session, protocol, session, ..) = crate::app_entry::acp_discovery::probe(
            &isolation,
            &context.data_dir,
            &install,
            &scratch,
            &snapshot,
            &manifest,
            &parsed,
            std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
        )?;
        wefton_transports::acp_manifest::community_probe_check(
            &manifest,
            &name,
            protocol,
            load_session,
            &excluded_agent_names,
        )
        .map_err(|e| failure(e.reason, &e.to_string(), ""))?;
        if protocol == 0 || !manifest.launch.acp_protocol_versions.contains(&protocol) {
            return Err(failure(
                "community_capability_mismatch",
                "probed protocol does not match the manifest",
                "探測到的協定與 manifest 不符",
            ));
        }
        let reported = if via_parser { parsed } else { session };
        let models = wefton_transports::acp_manifest::discovered_models(&manifest, &reported);
        if manifest.models.kind != "none" && models.is_empty() {
            return Err(missing());
        }
        Ok(ProbedIdentity {
            version,
            agent_name: name,
            models,
            protocol_version: protocol,
        })
    })()?;
    if std::fs::read(&canonical).ok().as_ref() != Some(&binary)
        || pinned_files.iter().any(|(p, h)| {
            std::fs::read(binary_dir.join(p)).map_or(true, |bytes| sha256_hex(&bytes) != *h)
        })
    {
        return Err(failure(
            "runtime_binary_changed",
            "The runtime changed during the probe",
            "探測時執行環境已變更",
        ));
    }
    let (warn_en, _) = community_warning();
    let record = CommunityAdmissionRecord {
        runtime_id: manifest.id.clone(),
        manifest_sha256: sha256_hex(manifest_text.as_bytes()),
        executable_sha256,
        pinned_files,
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        data_dir_identity: context.data_dir.to_string_lossy().into_owned(),
        machine_id: crate::app_entry::runtime_fetch::machine_id().unwrap_or_default(),
        agent_name: probed.agent_name.clone(),
        binary_path: std::fs::canonicalize(Path::new(&binary_path))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(binary_path.clone()),
        models: probed.models,
        protocol_version: probed.protocol_version,
        version: probed.version.clone(),
        actor: actor.clone(),
        accepted_warning: COMMUNITY_CONSENT.to_owned(),
        admitted_at: format!(
            "unix:{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        ),
    };
    publish(
        args,
        context,
        &record.runtime_id,
        Some((&manifest_text, &record)),
    )?;
    if context.json_output || args.iter().any(|a| a == "--json") {
        return Ok(serde_json::json!({"runtime_id": record.runtime_id, "runtime_tier": "community", "admission": "community", "runtime_admission": "community", "version": record.version, "agent_name": record.agent_name, "protocol_version": record.protocol_version, "actor": record.actor, "admitted_at": record.admitted_at, "warning_en": warn_en, "warning_zh_tw": community_warning().1, "confirmed_en": COMMUNITY_CONSENT, "confirmed_zh_tw": COMMUNITY_CONSENT_ZH_TW}).to_string() + "\n");
    }
    Ok(format!(
        "added {} (community / unverified) / 已加入社群（未驗證）執行環境\n{COMMUNITY_CONSENT}\n{COMMUNITY_CONSENT_ZH_TW}\n",
        record.runtime_id
    ))
}

fn publication_error() -> WeftonError {
    failure(
        "io_error",
        "cannot publish community installation",
        "無法寫入社群安裝紀錄",
    )
}
fn publish(
    args: &[String],
    context: &GlobalContext,
    id: &str,
    add: Option<(&str, &CommunityAdmissionRecord)>,
) -> Result<serde_json::Value, WeftonError> {
    let root = &context.data_dir;
    let tx = Publication::begin(root, id).map_err(|_| publication_error())?;
    let result = (|| {
        // Read the attribution of the row being removed under the publication lock.
        let previous = if add.is_none() {
            index(&context.data_dir)
                .map_err(refusal)?
                .remove(id)
                .ok_or_else(|| {
                    failure(
                        "community_admission_missing",
                        "no community admission for this runtime",
                        "此 runtime 沒有社群加入紀錄",
                    )
                })?
        } else {
            serde_json::Value::Null
        };
        tx.update(id, add)
            .map_err(|e| failure(e.reason, &e.to_string(), ""))?;
        append_audit(root, if add.is_some() { "add" } else { "remove" }, id)?;
        sync_registry(args, context, "", add.map(|(_, record)| record))?;
        if add.is_some() {
            let current = load_admission(root, id).map_err(refusal)?;
            // Another add can finish while the candidate was being probed.
            let home = std::env::home_dir().ok_or_else(publication_error)?;
            crate::app_entry::community_login::validate(root, &current.manifest, &home)
                .map_err(refusal)?;
            if current.manifest.login.linux_dir.is_some() {
                wefton_host_state::community_store::ensure(root, id).map_err(|reason| {
                    refusal(wefton_contracts::runtime_list::resolve::Refusal::new(
                        reason, id,
                    ))
                })?;
            }
        } else {
            // Last operation under the publication lock. Older admissions
            // may never have had a store. Do not follow aliases to one.
            use wefton_host_state::community_store::{MISSING, existing};
            let failed = || {
                failure(
                    "community_store_remove_failed",
                    &format!(
                        "Cannot remove logins/community/{id}. Check the directory and its permissions"
                    ),
                    "無法移除社群登入資料，請檢查目錄和權限",
                )
            };
            match existing(root, id) {
                Ok(store) => std::fs::remove_dir_all(store).map_err(|_| failed())?,
                Err(MISSING) => {}
                Err(_) => return Err(failed()),
            }
        }
        Ok(previous)
    })();
    tx.finish(result.is_ok()).map_err(|_| publication_error())?;
    result
}
/// Hold the removed community install exclusive (waiting at most 2 s),
/// so nothing runs from it while its admission and store go. No admission
/// means nothing to hold: the removal itself says so.
#[cfg(target_os = "linux")]
fn remove_guard(
    runtime_id: &str,
    context: &GlobalContext,
    actor: &str,
) -> Result<Option<Box<dyn wefton_artifacts::native_lease::ExclusiveHold>>, WeftonError> {
    use wefton_artifacts::native_lease::{EXCLUSIVE_LOCK_WAIT, HoldError};
    let install = index(&context.data_dir)
        .ok()
        .and_then(|mut rows| rows.remove(runtime_id))
        .and_then(|row| row.get("executable_sha256")?.as_str().map(str::to_owned))
        .and_then(|sha| wefton_host_state::run_locks::install_for_digest(&sha));
    let Some(install) = install else {
        return Ok(None);
    };
    let exclusion =
        crate::app_entry::install_exclusion::data_dir_exclusion(context.data_dir.clone());
    match exclusion.hold_exclusive_waiting(runtime_id, &install, EXCLUSIVE_LOCK_WAIT) {
        Ok(held) => Ok(Some(held)),
        Err(HoldError::Busy) => Err(wefton_host_state::run_locks::install_busy_sentence(
            runtime_id,
            &install,
            wefton_host_state::run_locks::BusySide::ExclusiveTaker,
            &wefton_foundation::next_command::PrintedCommand::wefton(&[
                "runtime",
                "community",
                "remove",
            ])
            .flag("runtime", runtime_id)
            .flag("actor", actor)
            .to_string(),
        )),
        Err(HoldError::Unsupported) => {
            Err(wefton_host_state::run_locks::lock_unsupported_sentence(
                &wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "runtime",
                    "community",
                    "remove",
                ])
                .flag("runtime", runtime_id)
                .flag("actor", actor)
                .to_string(),
            ))
        }
        Err(HoldError::Unavailable) => Err(failure(
            "io_error",
            "the install lock is unavailable",
            "安裝鎖定無法使用",
        )),
    }
}

fn run_remove(args: &[String], context: &GlobalContext) -> Result<String, WeftonError> {
    const KNOWN_FLAGS: &[&str] = &[
        "--data-dir",
        "--project",
        "--actor",
        "--json",
        "--human",
        "--manifest",
        "--runtime-binary",
        "--pin-sha256",
        "--accept-unverified",
        "--runtime",
    ];
    if args
        .iter()
        .any(|a| a.starts_with("--") && !KNOWN_FLAGS.contains(&a.as_str()))
    {
        return Err(failure(
            "usage_error",
            "Use runtime community add|list|login|remove",
            "請使用 runtime community add|list|login|remove",
        ));
    }
    let runtime_id = flag(args, "--runtime")
        .ok_or_else(|| failure("usage_error", "--runtime is required", "需要 --runtime"))?;
    // Removing an admission is a person's act like adding one: the one
    // person question, so an MCP call never removes an admitted program.
    let given = flag(args, "--actor").or_else(|| context.actor.clone());
    let actor = match wefton_cli::person::admit_person(
        given.as_deref(),
        context.data_source == "worker-cli",
    ) {
        Ok(person) => person.actor().to_owned(),
        Err(
            wefton_cli::person::PersonRefused::MissingClaim
            | wefton_cli::person::PersonRefused::InvalidClaim
            | wefton_cli::person::PersonRefused::AgentClaim,
        ) => {
            return Err(failure(
                "usage_error",
                "--actor human:<name> is required",
                "需要 --actor human:<名稱>",
            ));
        }
        Err(_) => {
            return Err(failure(
                "human_required",
                "only a person can remove a community runtime; ask them to run this command",
                "只有本人可以移除社群執行環境；請本人執行這個指令",
            ));
        }
    };
    // Removing an install holds it exclusive, so no turn, sign-in, probe
    // or usage query runs from it while its admission and store go.
    #[cfg(not(target_os = "linux"))]
    let _ = actor.as_str();
    #[cfg(target_os = "linux")]
    let _remove_hold = remove_guard(&runtime_id, context, &actor)?;
    let record = publish(args, context, &runtime_id, None)?;
    if context.json_output || args.iter().any(|a| a == "--json") {
        return Ok(serde_json::json!({"runtime_id": runtime_id, "removed": true, "warning_en":community_warning().0,"warning_zh_tw":community_warning().1,"runtime_tier": "community", "admission": "community", "runtime_admission": "community", "version": record["version"], "actor": record["actor"], "admitted_at": record["admitted_at"]}).to_string() + "\n");
    }
    Ok(format!(
        "removed {runtime_id} (community / unverified) / 已移除社群（未驗證）執行環境\n"
    ))
}

pub fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let operation = op_of(args);
    let mut translated = args.to_vec();
    for i in 0..translated.len().saturating_sub(1) {
        let is_path = match operation {
            "add" => matches!(translated[i].as_str(), "--manifest" | "--runtime-binary"),
            "login" => translated[i] == "--import",
            _ => false,
        };
        if is_path {
            translated[i + 1] = crate::context_defaults::translate_cli_path(&translated[i + 1])?;
        }
    }
    let args = translated.as_slice();
    let text = match operation {
        "add" => run_add(args, context)?,
        "login" => login::run(args, context)?,
        "remove" => run_remove(args, context)?,
        _ => run_community(args.get(1..).unwrap_or_default(), &context.data_dir)?,
    };
    out.write_all(&wefton_foundation::redact::scrub_bytes(text.as_bytes()))
        .map_err(|_| failure("io_error", "cannot write output", "無法寫出輸出"))?;
    Ok(ExitCode::Success)
}

#[cfg(test)]
#[path = "commands/runtime_community_tests.rs"]
mod community_tests;
