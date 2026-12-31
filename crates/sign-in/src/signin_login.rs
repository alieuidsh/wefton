#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginArgs {
    pub runtime_id: String,
    pub sandbox: Option<std::path::PathBuf>,
    pub name: Option<String>,
    pub network: Option<crate::signin_flow::LoginNetwork>,
    pub log_only: bool,
    pub logins_dir: Option<std::path::PathBuf>,
    pub storage: Option<crate::store_plan::LoginStorage>,
    pub force_reuse: bool,
    pub dry_run: bool,
    pub actor: String,
    pub data_dir: std::path::PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginMigrateArgs {
    pub runtime_id: String,
    pub sandbox: Option<std::path::PathBuf>,
    pub name: Option<String>,
    pub dry_run: bool,
    pub actor: String,
    pub data_dir: std::path::PathBuf,
}

pub fn login_phase_ms() -> u64 {
    60_000
}

pub fn login_lifetime_ms() -> u64 {
    900_000
}

pub fn login_dispose_ms() -> u64 {
    5_000
}

pub fn resolve_login_sandbox(
    _explicit: Option<&std::path::Path>,
    _setup_sandbox: Option<&std::path::Path>,
    _recorded_default: Option<&std::path::Path>,
    _on_line: &mut dyn FnMut(&str),
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    if let Some(path) = _explicit.or(_setup_sandbox) {
        return Ok(path.to_path_buf());
    }
    if let Some(path) = _recorded_default {
        _on_line(&format!("sandbox file / 沙箱檔案: {}", path.display()));
        return Ok(path.to_path_buf());
    }
    Err(login_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "login needs --sandbox <file.json>; run wefton setup first",
        "sandbox_policy_required",
    ))
}

fn login_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginBounds {
    pub phase_ms: u64,
    pub lifetime_ms: u64,
    pub dispose_ms: u64,
}

#[derive(Clone)]
pub struct SigninInputs {
    pub login_table: wefton_foundation::core_error::JsonValue,
    pub cli_aliases: std::collections::BTreeMap<String, Vec<String>>,
    pub monotonic_now: std::sync::Arc<dyn Fn() -> std::time::Duration + Send + Sync>,
    pub bounds: crate::signin_login::LoginBounds,
    pub redaction: wefton_foundation::signin_redact::SigninRedactionPolicy,
    pub held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    pub recorded_sandbox: RecordedSandboxFn,
}

pub type RecordedSandboxFn = std::sync::Arc<
    dyn Fn(
            &std::path::Path,
        )
            -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct SigninCoordinator {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _isolation: std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
    _recording: std::sync::Arc<dyn crate::signin_record::SigninRecordingPort>,
    _inputs: crate::signin_login::SigninInputs,
}

pub fn signin_coordinator(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _isolation: std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
    _recording: std::sync::Arc<dyn crate::signin_record::SigninRecordingPort>,
    _inputs: crate::signin_login::SigninInputs,
) -> crate::signin_login::SigninCoordinator {
    SigninCoordinator {
        _state,
        _backend,
        _isolation,
        _recording,
        _inputs,
    }
}

impl SigninCoordinator {
    pub fn verify_login_file(
        &self,
        runtime_id: &str,
        volume: &std::path::Path,
        credential_name: &str,
        not_before: std::time::SystemTime,
        now: std::time::SystemTime,
    ) -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        verify_login_file(
            self._state.filesystem(),
            runtime_id,
            volume,
            credential_name,
            not_before,
            now,
        )
    }

    fn login_unsupported(&self, requested: &str) -> wefton_foundation::core_error::WeftonError {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};
        fn object(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
            if let JsonValue::Object(value) = value {
                Some(value)
            } else {
                None
            }
        }
        let root = object(&self._inputs.login_table);
        let runtimes = root.and_then(|v| v.get("runtimes")).and_then(object);
        let mut known = Vec::new();
        if let Some(rows) = runtimes {
            for id in rows.keys() {
                for name in [id.as_str(), id.rsplit('.').next().unwrap_or(id)] {
                    if !known.contains(&name) {
                        known.push(name);
                    }
                }
            }
        }
        for name in self._inputs.cli_aliases.keys() {
            if !known.contains(&name.as_str()) {
                known.push(name);
            }
        }
        let details = std::collections::BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("login_unsupported".to_string()),
            ),
            (
                "pluginId".to_string(),
                JsonValue::String(requested.to_string()),
            ),
        ]);
        wefton_error(
            ErrorCode::InvalidInput,
            &format!(
                "no container login is defined for {} (known: {})",
                requested,
                if known.is_empty() {
                    "none".to_string()
                } else {
                    known.join(", ")
                }
            ),
            &details,
            &self._inputs.held,
        )
    }

    fn selected_runtime(
        &self,
        requested: &str,
    ) -> Result<
        (
            String,
            std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_foundation::core_error::{JsonValue, wefton_error};
        fn object(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
            if let JsonValue::Object(value) = value {
                Some(value)
            } else {
                None
            }
        }
        let root = object(&self._inputs.login_table);
        let runtimes = root.and_then(|v| v.get("runtimes")).and_then(object);
        let unsupported = || self.login_unsupported(requested);
        let no_login = root.and_then(|v| v.get("no_login")).and_then(object);
        let mut ids = std::collections::BTreeSet::new();
        if let Some(rows) = runtimes {
            ids.extend(rows.keys());
        }
        if let Some(rows) = no_login {
            ids.extend(rows.keys());
        }
        let selected = if ids.iter().any(|id| id.as_str() == requested) {
            Some(requested)
        } else {
            for (alias, targets) in &self._inputs.cli_aliases {
                if alias.eq_ignore_ascii_case(requested)
                    && (targets.is_empty()
                        || targets
                            .iter()
                            .any(|target| !ids.iter().any(|id| *id == target)))
                {
                    return Err(unsupported());
                }
            }
            let mut matches = ids.into_iter().filter(|id| {
                id.rsplit('.')
                    .next()
                    .unwrap_or(id)
                    .eq_ignore_ascii_case(requested)
                    || self._inputs.cli_aliases.iter().any(|(alias, targets)| {
                        alias.eq_ignore_ascii_case(requested) && targets.contains(id)
                    })
            });
            let first = matches.next();
            if matches.next().is_some() {
                None
            } else {
                first.map(String::as_str)
            }
        }
        .ok_or_else(unsupported)?;
        if let Some(JsonValue::String(mode)) = no_login.and_then(|rows| rows.get(selected)) {
            return Err(wefton_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                &format!(
                    "{} needs no login: it uses {}; see api-route show",
                    requested, mode
                ),
                &std::collections::BTreeMap::from([
                    (
                        "reason".to_string(),
                        JsonValue::String("login_unsupported".to_string()),
                    ),
                    (
                        "pluginId".to_string(),
                        JsonValue::String(requested.to_string()),
                    ),
                ]),
                &self._inputs.held,
            ));
        }
        let row = runtimes
            .and_then(|rows| rows.get(selected))
            .and_then(object)
            .ok_or_else(unsupported)?;
        Ok((selected.to_string(), row.clone()))
    }

    fn selected_plan(
        &self,
        requested: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, wefton_foundation::core_error::WeftonError>
    {
        use wefton_foundation::core_error::JsonValue;
        let unsupported = || self.login_unsupported(requested);
        let (_selected, row) = self.selected_runtime(requested)?;
        fn object(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
            if let JsonValue::Object(value) = value {
                Some(value)
            } else {
                None
            }
        }
        let status = row.get("status").and_then(object).ok_or_else(unsupported)?;
        let command = match status.get("command") {
            Some(JsonValue::String(value)) => value.clone(),
            _ => return Err(unsupported()),
        };
        let args = match status.get("args") {
            Some(JsonValue::Array(values)) => values
                .iter()
                .map(|v| match v {
                    JsonValue::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(unsupported)?,
            _ => return Err(unsupported()),
        };
        let login_dir = match row.get("hostLoginDir") {
            Some(JsonValue::String(value)) if !value.is_empty() => {
                let path = std::path::PathBuf::from(value);
                if path.is_absolute() { Some(path) } else { None }
            }
            _ => None,
        };
        Ok(wefton_feature_ports::signin::LoginPlan {
            status_command: command,
            status_args: args,
            login_dir,
        })
    }
}

impl wefton_feature_ports::signin::SigninService for SigninCoordinator {
    fn plan_login(
        &self,
        runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, wefton_foundation::core_error::WeftonError>
    {
        self.selected_plan(runtime_id)
    }
    fn login_status(
        &self,
        runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginStatus, wefton_foundation::core_error::WeftonError>
    {
        let plan = self.selected_plan(runtime_id)?;
        let signed_in = match plan.login_dir {
            Some(path) => self
                ._state
                .filesystem()
                .readable_dir(&path)
                .unwrap_or(false),
            None => false,
        };
        let detail = if signed_in {
            "looks logged in (login folder configured and readable; authentication not verified)"
        } else {
            "not ready (login folder missing, unreadable or not configured)"
        };
        Ok(wefton_feature_ports::signin::LoginStatus {
            signed_in,
            detail: detail.to_string(),
        })
    }
    fn credential_reference(
        &self,
        runtime_id: &str,
    ) -> Result<
        wefton_feature_ports::signin::CredentialReference,
        wefton_foundation::core_error::WeftonError,
    > {
        let (_id, row) = self.selected_runtime(runtime_id)?;
        let Some(raw) = row.get("credentialBinding") else {
            return Err(login_error(
                wefton_foundation::core_error::ErrorCode::Unsupported,
                "credential binding is unavailable",
                "credential_binding_unavailable",
            ));
        };
        let inconsistent = || {
            login_error(
                wefton_foundation::core_error::ErrorCode::Forbidden,
                "credential binding is inconsistent",
                "credential_binding_inconsistent",
            )
        };
        let Some(binding) = binding_object(raw) else {
            return Err(inconsistent());
        };
        let Some(parsed) = parse_credential_binding(binding) else {
            return Err(inconsistent());
        };
        let reference =
            match wefton_state_ports::credentials::credential_reference(&parsed.reference) {
                Ok(reference) => reference,
                Err(_) => return Err(inconsistent()),
            };
        let text = wefton_state_ports::credentials::credential_reference_text(&reference);
        if parsed
            .context
            .credential_reference
            .as_deref()
            .is_some_and(|selected| selected != text)
        {
            return Err(inconsistent());
        }
        if !parsed.data_root.is_absolute() {
            return Err(inconsistent());
        }
        let bound = match self._state.filesystem().bound_data_root() {
            Ok(path) => path,
            Err(_) => {
                return Err(login_error(
                    wefton_foundation::core_error::ErrorCode::Unsupported,
                    "bound data root identity is unavailable",
                    "credential_binding_unavailable",
                ));
            }
        };
        if parsed.data_root != bound {
            return Err(inconsistent());
        }
        let lease = self
            ._state
            .credentials()
            .acquire(&reference, &parsed.context)?;
        lease.close()?;
        Ok(wefton_feature_ports::signin::CredentialReference)
    }
    fn earlier_login_store(
        &self,
        runtime_id: &str,
    ) -> Result<
        Option<wefton_feature_ports::signin::LoginStoreRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        let (id, row) = self.selected_runtime(runtime_id)?;
        let name = selected_store_name(&row)?;
        let volume = format!("wefton-login-{id}-{name}");
        let timeout = std::time::Duration::from_millis(self._inputs.bounds.phase_ms);
        let inspect = ["volume".to_string(), "inspect".to_string(), volume.clone()];
        let (code, stdout, stderr) = self._backend.engine_command(&inspect, timeout)?;
        if code != 0 {
            if output_says_absent(&stdout, &stderr, &volume) {
                return Ok(None);
            }
            return Err(login_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "login volume inspection failed",
                "login_store_inspect_failed",
            ));
        }
        let record = match one_volume(&stdout) {
            Some(record) => record,
            None => {
                return Err(login_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    "login volume metadata is malformed",
                    "login_store_metadata_malformed",
                ));
            }
        };
        if !volume_labels_match(&record, &id, &name) {
            return Err(login_error(
                wefton_foundation::core_error::ErrorCode::Forbidden,
                "existing volume is not the requested login volume",
                "login_volume_conflict",
            ));
        }
        let (created, display) = volume_created(record.get("CreatedAt"));
        let ps = [
            "ps".to_string(),
            "-a".to_string(),
            "--filter".to_string(),
            format!("volume={volume}"),
            "--format".to_string(),
            "json".to_string(),
        ];
        let (ps_code, ps_out, _) = self._backend.engine_command(&ps, timeout)?;
        if ps_code != 0 {
            return Err(login_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "login volume use is unknown",
                "login_store_use_unknown",
            ));
        }
        let in_use = match volume_in_use(&ps_out) {
            Some(in_use) => in_use,
            None => {
                return Err(login_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    "login volume use is unknown",
                    "login_store_use_unknown",
                ));
            }
        };
        Ok(Some(wefton_feature_ports::signin::LoginStoreRecord {
            label: format!("found a sign-in from an earlier wefton install (created {display})"),
            created,
            in_use,
            owned: true,
        }))
    }
}

pub fn construct(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    _services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let _recorded_sandbox: RecordedSandboxFn = std::sync::Arc::new(|_| {
        Err(login_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "recorded sandbox resolver unavailable",
            "recorded_sandbox_unavailable",
        ))
    });

    Err(login_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "sign-in construction inputs unavailable",
        "signin_inputs_unavailable",
    ))
}

fn login_actor_gate(
    actor: &str,
    runtime_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if wefton_policy_rules::rbac::is_human_principal(actor) {
        return Ok(());
    }
    let tool = runtime_id.rsplit('.').next().unwrap_or(runtime_id);
    let login = wefton_foundation::next_command::PrintedCommand::wefton(&["login"]).arg(tool);
    Err(login_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        &format!(
            "only a person can sign in: ask the person to run `{login}` / 只有本人可以登入：請本人執行 `{login}`"
        ),
        "login_actor_required",
    ))
}

pub fn run_login(
    _signin: &crate::signin_login::SigninCoordinator,
    _args: &crate::signin_login::LoginArgs,
    _on_line: &mut dyn FnMut(&str),
) -> Result<i32, wefton_foundation::core_error::WeftonError> {
    login_actor_gate(&_args.actor, &_args.runtime_id)?;
    if _args.log_only && _args.network != Some(crate::signin_flow::LoginNetwork::Allowlist) {
        return Err(login_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "--log-only belongs to --network allowlist",
            "login_network_invalid",
        ));
    }
    _signin.selected_plan(&_args.runtime_id)?;

    if let Some(name) = &_args.name {
        crate::signin_flow::validate_login_folder_name(name)?;
        if crate::signin_flow::is_protected_login_folder(
            name,
            &protected_login_folders(&_signin._inputs.login_table),
        ) {
            let mut error = login_error(
                wefton_foundation::core_error::ErrorCode::Forbidden,
                &format!(
                    "{name} is a host-derived login folder that running projects may mount: it is never used by \"wefton login\" / {name} 是主機衍生的登入資料夾，執行中的專案可能掛載它；「wefton login」絕不使用此資料夾"
                ),
                "login_folder_protected",
            );
            error.details.insert(
                "name".to_string(),
                wefton_foundation::core_error::JsonValue::String(name.clone()),
            );
            return Err(error);
        }
    }

    Err(login_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        &human_login_required(&_args.runtime_id),
        "login_launch_unavailable",
    ))
}

fn protected_login_folders(table: &wefton_foundation::core_error::JsonValue) -> Vec<String> {
    match table {
        wefton_foundation::core_error::JsonValue::Object(map) => {
            match map.get("protectedFolders") {
                Some(wefton_foundation::core_error::JsonValue::Array(items)) => items
                    .iter()
                    .filter_map(|item| match item {
                        wefton_foundation::core_error::JsonValue::String(name) => {
                            Some(name.clone())
                        }
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

fn human_login_required(runtime_id: &str) -> String {
    let command =
        start_runtime_login(runtime_id).unwrap_or_else(|_| "wefton login <runtime-id>".into());
    format!("human login required: {command}")
}

pub fn start_runtime_login(
    runtime_id: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if runtime_id.is_empty()
        || !runtime_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(login_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "invalid login runtime identifier",
            "login_runtime_invalid",
        ));
    }
    if runtime_id.starts_with("unverified.") {
        return Ok(wefton_foundation::next_command::PrintedCommand::wefton(&[
            "runtime",
            "community",
            "login",
        ])
        .flag("runtime", runtime_id)
        .flag_raw("actor", "human:<name>")
        .to_string());
    }
    Ok(
        wefton_foundation::next_command::PrintedCommand::wefton(&["login"])
            .arg(runtime_id)
            .to_string(),
    )
}

pub fn verify_login_file(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    runtime_id: &str,
    volume: &std::path::Path,
    credential_name: &str,
    not_before: std::time::SystemTime,
    now: std::time::SystemTime,
) -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
    let command = start_runtime_login(runtime_id)?;
    let refused = |check: &str| {
        let mut error = login_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            &format!("human login required: {command}"),
            "human_login_required",
        );
        error.details.insert(
            "check".to_string(),
            wefton_foundation::core_error::JsonValue::String(check.to_string()),
        );
        error
    };
    let path = std::path::Path::new(credential_name);
    if !volume.is_absolute() {
        return Err(refused("volume_not_absolute"));
    }
    if path.components().count() != 1
        || !matches!(
            path.components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return Err(refused("name_invalid"));
    }
    if not_before > now {
        return Err(refused("not_before_in_future"));
    }
    let metadata = filesystem
        .credential_file_metadata(&volume.join(path))
        .map_err(|_| refused("metadata_unreadable"))?;
    if metadata.size == 0 {
        return Err(refused("empty"));
    }
    if metadata.mode & 0o170000 != 0o100000 {
        return Err(refused("not_regular_file"));
    }
    if metadata.owner_uid != metadata.effective_uid {
        return Err(refused("owner_mismatch"));
    }
    if metadata.modified < not_before {
        return Err(refused("modified_before_not_before"));
    }
    if metadata.modified > now {
        return Err(refused("modified_after_now"));
    }
    Ok(metadata.modified)
}

use crate::signin_flow::{LoginHelperOutput, flow_error, json_str, json_to_serde, object_map};
use wefton_foundation::core_error::JsonValue;

struct ParsedBinding {
    reference: String,
    data_root: std::path::PathBuf,
    context: wefton_contracts::usage_records::UsageLaunchContext,
}

fn binding_object(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn binding_string<'a>(
    map: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match map.get(key) {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.as_str()),
        _ => None,
    }
}

fn parse_credential_binding(
    map: &std::collections::BTreeMap<String, JsonValue>,
) -> Option<ParsedBinding> {
    let reference = binding_string(map, "reference")?.to_string();
    let data_root = std::path::PathBuf::from(binding_string(map, "dataRoot")?);
    let identity = binding_string(map, "effectiveOsIdentity")?.to_string();
    let launch = binding_string(map, "launchContextRef")?.to_string();
    let credential_reference = match map.get("credentialReference") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(text)) => Some(text.clone()),
        Some(_) => return None,
    };
    let access_requirements = match map.get("accessRequirements") {
        None => Vec::new(),
        Some(JsonValue::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    JsonValue::String(text) => values.push(text.clone()),
                    _ => return None,
                }
            }
            values
        }
        Some(_) => return None,
    };
    Some(ParsedBinding {
        reference,
        data_root,
        context: wefton_contracts::usage_records::UsageLaunchContext {
            effective_os_identity: identity,
            launch_context_ref: launch,
            credential_reference,
            access_requirements,
        },
    })
}

fn selected_store_name(
    row: &std::collections::BTreeMap<String, JsonValue>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let raw = if row.contains_key("selectedName") {
        row.get("selectedName")
    } else {
        row.get("folder")
    };
    match raw {
        Some(JsonValue::String(name)) => {
            crate::signin_flow::validate_login_folder_name(name)?;
            Ok(name.clone())
        }
        _ => Err(login_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "login store selection is unavailable",
            "login_store_selection_unavailable",
        )),
    }
}

fn output_says_absent(stdout: &[u8], stderr: &[u8], volume: &str) -> bool {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    );
    let text = text.trim();
    text.eq_ignore_ascii_case("no such volume")
        || text.eq_ignore_ascii_case("error: no such volume")
        || text.eq_ignore_ascii_case(&format!("error: no such volume: {volume}"))
        || text.eq_ignore_ascii_case(&format!("error: no such volume {volume}: no such volume"))
}

fn one_volume(bytes: &[u8]) -> Option<serde_json::Map<String, serde_json::Value>> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let items = value.as_array()?;
    if items.len() != 1 {
        return None;
    }
    items[0].as_object().cloned()
}
fn volume_label<'a>(
    record: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<&'a str> {
    record.get("Labels")?.as_object()?.get(key)?.as_str()
}
fn volume_labels_match(
    record: &serde_json::Map<String, serde_json::Value>,
    id: &str,
    name: &str,
) -> bool {
    volume_label(record, "WEFTON_LOGIN") == Some("true")
        && volume_label(record, "WEFTON_RUNTIME") == Some(id)
        && volume_label(record, "WEFTON_LOGIN_NAME") == Some(name)
}
fn volume_created(value: Option<&serde_json::Value>) -> (Option<std::time::SystemTime>, String) {
    let Some(text) = value.and_then(|item| item.as_str()) else {
        return (None, "date unavailable".to_string());
    };
    match parse_rfc3339_z(text) {
        Some(time) => (Some(time), text.to_string()),
        None => (None, "date unavailable".to_string()),
    }
}
fn volume_in_use(bytes: &[u8]) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    Some(!value.as_array()?.is_empty())
}
fn parse_rfc3339_z(text: &str) -> Option<std::time::SystemTime> {
    let (date, rest) = text.split_once('T')?;
    let rest = rest.strip_suffix('Z')?;
    let (hms, frac) = match rest.split_once('.') {
        Some((hms, frac)) => (hms, Some(frac)),
        None => (rest, None),
    };
    let nanos = match frac {
        None => 0,
        Some(frac) => fraction_nanos(frac)?,
    };
    let mut dates = date.split('-');
    let year: i32 = dates.next()?.parse().ok()?;
    let month: u32 = dates.next()?.parse().ok()?;
    let day: u32 = dates.next()?.parse().ok()?;
    if dates.next().is_some() || !civil_date_ok(year, month, day) {
        return None;
    }
    let mut clock = hms.split(':');
    let hour: u32 = clock.next()?.parse().ok()?;
    let minute: u32 = clock.next()?.parse().ok()?;
    let second: u32 = clock.next()?.parse().ok()?;
    if clock.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    if days < 0 {
        return None;
    }
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600)?
        .checked_add(i64::from(minute) * 60)?
        .checked_add(i64::from(second))?;
    if secs < 0 {
        return None;
    }
    Some(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(secs as u64, nanos))
}
fn fraction_nanos(frac: &str) -> Option<u32> {
    if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut padded = frac.to_string();
    while padded.len() < 9 {
        padded.push('0');
    }
    padded.parse().ok()
}
fn civil_date_ok(year: i32, month: u32, day: u32) -> bool {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max).contains(&day)
}
fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    if !civil_date_ok(year, month, day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * u64::from(mp) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(i64::from(era) * 146_097 + doe as i64 - 719_468)
}

fn stop_login_pty(
    io: &mut dyn crate::signin_flow::PtyOwner,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let terminated = io.terminate();
    let killed = io.kill();
    terminated?;
    killed
}

fn abandon_login_pty(
    io: &mut dyn crate::signin_flow::PtyOwner,
    error: wefton_foundation::core_error::WeftonError,
) -> Result<crate::signin_flow::LoginHelperOutput, wefton_foundation::core_error::WeftonError> {
    stop_login_pty(io)?;
    Err(error)
}

pub fn drive_login_pty(
    argv: &[String],
    input: &[u8],
    bound_ms: u64,
    io: &mut dyn crate::signin_flow::PtyOwner,
    elapsed_ms: &mut dyn FnMut() -> u64,
) -> Result<crate::signin_flow::LoginHelperOutput, wefton_foundation::core_error::WeftonError> {
    if argv.is_empty() || argv.iter().any(|arg| arg.is_empty() || arg.contains('\0')) {
        return Err(login_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "login pty command is empty",
            "login_pty_argv_empty",
        ));
    }
    io.start(argv)?;
    if !input.is_empty()
        && let Err(error) = io.write_stdin(input)
    {
        return abandon_login_pty(io, error);
    }
    if let Err(error) = io.close_stdin() {
        return abandon_login_pty(io, error);
    }
    let mut stdout = Vec::new();
    let mut buf = [0u8; 8192];
    let mut polls = 0u64;
    let output = |code, bytes: &[u8]| crate::signin_flow::LoginHelperOutput {
        exit_code: code,
        stdout: String::from_utf8_lossy(bytes).into_owned(),
    };
    loop {
        polls += 1;
        let read = match io.read_stdout(&mut buf) {
            Ok(read) => read,
            Err(error) => return abandon_login_pty(io, error),
        };
        if read > 0 {
            stdout.extend_from_slice(&buf[..read]);
        }
        if stdout.len() > 1_048_576 {
            stop_login_pty(io)?;
            return Ok(output(2, b""));
        }
        match io.try_wait() {
            Ok(Some(code)) => return Ok(output(code, &stdout)),
            Ok(None) => {}
            Err(error) => return abandon_login_pty(io, error),
        }
        let elapsed = elapsed_ms();
        let capped = polls.saturating_mul(10) >= bound_ms.max(1);
        if elapsed >= bound_ms || capped {
            if let Err(error) = io.terminate() {
                let _ = io.kill();
                return Err(error);
            }
            match io.try_wait() {
                Ok(Some(code)) => return Ok(output(code, &stdout)),
                Ok(None) => {}
                Err(error) => {
                    let _ = io.kill();
                    return Err(error);
                }
            }
            let after = elapsed_ms();
            if after.saturating_sub(elapsed) < 500 && !capped {
                match io.try_wait() {
                    Ok(Some(code)) => return Ok(output(code, &stdout)),
                    Ok(None) => {}
                    Err(error) => {
                        let _ = io.kill();
                        return Err(error);
                    }
                }
            }
            io.kill()?;
            return match io.try_wait() {
                Ok(code) => Ok(output(code.unwrap_or(124), &stdout)),
                Err(error) => Err(error),
            };
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

pub fn project_login_rpc(
    spec: &JsonValue,
    child_output: &[u8],
) -> Result<LoginHelperOutput, wefton_foundation::core_error::WeftonError> {
    let Some(map) = object_map(spec) else {
        return Err(flow_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "login rpc spec must be an object",
            "login_spec_invalid",
        ));
    };
    if child_output.len() > 1_048_576 {
        return Ok(unknown_rpc(None));
    }
    let ndjson = map.get("framing").and_then(json_str) == Some("ndjson");
    let frames = match parse_frames(child_output, ndjson) {
        Ok(frames) => frames,
        Err(()) => return Ok(unknown_rpc(None)),
    };
    if frames.is_empty() {
        return Ok(unknown_rpc(None));
    }
    let login_method = map.get("loginMethod").and_then(json_str);
    let path: Vec<&str> = match map.get("path") {
        Some(JsonValue::Array(items)) => items.iter().filter_map(json_str).collect(),
        _ => Vec::new(),
    };
    let equals = map.get("equals").map(json_to_serde);
    let absent: Vec<serde_json::Value> = match map.get("absent") {
        Some(JsonValue::Array(items)) => items.iter().map(json_to_serde).collect(),
        _ => Vec::new(),
    };
    let mut stdout = String::new();
    for message in frames {
        let id = message.get("id").and_then(|v| v.as_i64());
        let error_code = message.pointer("/error/code").and_then(|v| v.as_i64());
        if id == Some(1) {
            if error_code == Some(-32601) && map.contains_key("initializeFallback") {
                continue;
            }
            if message.get("error").is_some() || message.get("result").is_none() {
                return Ok(unknown_rpc(
                    (error_code == Some(-32601) && login_method.is_some())
                        .then_some("login_msp_unsupported"),
                ));
            }
            continue;
        }
        if id == Some(2) && login_method.is_some() {
            if error_code == Some(-32601) {
                return Ok(unknown_rpc(Some("login_msp_unsupported")));
            }
            let result = message.get("result");
            let url = result
                .and_then(|v| v.get("verificationUrl"))
                .and_then(|v| v.as_str());
            let code = result
                .and_then(|v| v.get("userCode"))
                .and_then(|v| v.as_str());
            let public = if message.get("error").is_none() {
                url.zip(code)
            } else {
                None
            };
            match public {
                Some((url, code)) => match public_login(url, code) {
                    Some(address) => {
                        stdout.push_str("WEFTON_LOGIN_PUBLIC ");
                        stdout.push_str(
                            &serde_json::json!({"address": address, "code": code}).to_string(),
                        );
                        stdout.push('\n');
                    }
                    None => return Ok(unknown_rpc(None)),
                },
                None => {
                    return Ok(unknown_rpc(error_code.and_then(|code| {
                        (code == -32601).then_some("login_msp_unsupported")
                    })));
                }
            }
            continue;
        }
        let result_id = if login_method.is_some() { 3 } else { 2 };
        if id == Some(result_id) {
            if message.get("error").is_some() || message.get("result").is_none() {
                return Ok(unknown_rpc(
                    (error_code == Some(-32601)).then_some("login_msp_unsupported"),
                ));
            }
            let mut value = message
                .get("result")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            for part in &path {
                value = value.get(*part).cloned().unwrap_or(serde_json::Value::Null);
            }
            if login_method.is_some() && absent.iter().any(|item| item == &value) {
                continue;
            }
            let authenticated = if equals.as_ref() == Some(&value) {
                Some(true)
            } else if absent.iter().any(|item| item == &value) {
                Some(false)
            } else {
                None
            };
            return Ok(match authenticated {
                Some(bit) => {
                    let mut line = format!("{stdout}{}", serde_json::json!({"authenticated": bit}));
                    line.push('\n');
                    LoginHelperOutput {
                        exit_code: 0,
                        stdout: line,
                    }
                }
                None => unknown_rpc(None),
            });
        }
    }
    Ok(unknown_rpc(None))
}

fn unknown_rpc(reason: Option<&str>) -> LoginHelperOutput {
    let mut stdout = String::new();
    if let Some(reason) = reason {
        stdout.push_str("WEFTON_LOGIN_ERROR ");
        stdout.push_str(reason);
        stdout.push('\n');
    }
    stdout.push_str("{\"authenticated\":null}\n");
    LoginHelperOutput {
        exit_code: 2,
        stdout,
    }
}

fn parse_frames(bytes: &[u8], ndjson: bool) -> Result<Vec<serde_json::Value>, ()> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if ndjson {
        return bytes
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).map_err(|_| ()))
            .collect();
    }
    let mut frames = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let Some(end) = find_header_end(rest) else {
            return if frames.is_empty() {
                Err(())
            } else {
                Ok(frames)
            };
        };
        let header = std::str::from_utf8(&rest[..end]).map_err(|_| ())?;
        let length = content_length(header)?;
        let start = end + 4;
        if rest.len() < start + length {
            return if frames.is_empty() {
                Err(())
            } else {
                Ok(frames)
            };
        }
        frames.push(serde_json::from_slice(&rest[start..start + length]).map_err(|_| ())?);
        rest = &rest[start + length..];
    }
    Ok(frames)
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(header: &str) -> Result<usize, ()> {
    for line in header.split('\n') {
        let line = line.trim().trim_end_matches('\r');
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("Content-Length") {
            let length: usize = value.trim().parse().map_err(|_| ())?;
            if length > 1_048_576 {
                return Err(());
            }
            return Ok(length);
        }
    }
    Err(())
}

fn public_login<'a>(url: &'a str, code: &str) -> Option<&'a str> {
    if url.len() > 2048 || !url.starts_with("https://") {
        return None;
    }
    if url.contains('#') || url.contains('@') {
        return None;
    }
    let rest = &url["https://".len()..];
    let (host, tail) = match rest.find(['/', '?']) {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if host.is_empty()
        || host.contains(':')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return None;
    }
    if !code_ok(code) {
        return None;
    }
    if let Some(query) = tail.split_once('?').map(|(_, query)| query) {
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let key = pair.split_once('=').map(|(key, _)| key).unwrap_or(pair);
            if key != "code" && key != "user_code" {
                return None;
            }
        }
    }
    Some(url)
}

fn code_ok(code: &str) -> bool {
    (4..=32).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_alphabetic() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    struct FakeEntry;
    impl wefton_state_ports::filesystem::PinnedEntry for FakeEntry {
        fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
            None
        }
        fn check(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
        fn check_parents(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
        fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
    }
    struct FakeFs(wefton_state_ports::filesystem::CredentialFileMetadata);
    impl wefton_state_ports::filesystem::FilesystemPort for FakeFs {
        fn credential_file_metadata(
            &self,
            _: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::CredentialFileMetadata,
            wefton_foundation::core_error::WeftonError,
        > {
            Ok(self.0.clone())
        }
        fn entry_stat(
            &self,
            _: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::EntryStat,
            wefton_foundation::core_error::WeftonError,
        > {
            Ok(wefton_state_ports::filesystem::EntryStat {
                link_count: 1,
                modified: std::time::UNIX_EPOCH,
            })
        }
        fn real_path(
            &self,
            _: &std::path::Path,
        ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn readable_dir(
            &self,
            _: &std::path::Path,
        ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn checked_path(
            &self,
            _: &std::path::Path,
            _: bool,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            Ok(Box::new(FakeEntry))
        }
        fn acquire(
            &self,
            _: &wefton_state_ports::filesystem::AcquisitionRequest,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn allocate_disposable_copy(
            &self,
            _: &wefton_state_ports::filesystem::AcquisitionRequest,
            _: &std::path::Path,
            _: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::DisposableCopy,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
    }
    #[test]
    fn login_metadata_checks_uid_size_type_and_freshness() {
        use wefton_state_ports::filesystem::CredentialFileMetadata;
        let epoch = std::time::UNIX_EPOCH;
        let mut metadata = CredentialFileMetadata {
            size: 1,
            mode: 0o100600,
            owner_uid: 42,
            effective_uid: 42,
            modified: epoch,
        };
        let check = |m: &CredentialFileMetadata, start| {
            verify_login_file(
                &FakeFs(m.clone()),
                "codex",
                std::path::Path::new(if cfg!(windows) { r"C:\login" } else { "/login" }),
                "credential",
                start,
                epoch,
            )
        };
        assert_eq!(check(&metadata, epoch).unwrap(), epoch);
        metadata.owner_uid = 41;
        assert_eq!(
            check(&metadata, epoch).unwrap_err().message,
            "human login required: wefton login codex"
        );
        metadata.owner_uid = 42;
        metadata.size = 0;
        assert!(check(&metadata, epoch).is_err());
        metadata.size = 1;
        metadata.mode = 0o120777;
        assert!(check(&metadata, epoch).is_err());
        metadata.mode = 0o100600;
        assert!(check(&metadata, epoch + std::time::Duration::from_secs(1)).is_err());
    }

    #[test]
    fn login_check_refuses_invalid_inputs_with_exact_error() {
        assert_eq!(
            human_login_required("codex"),
            "human login required: wefton login codex"
        );
        assert!(start_runtime_login("bad;command").is_err());
    }

    #[test]
    fn login_instructions_do_not_embed_shell_input() {
        assert_eq!(
            human_login_required("openai.codex"),
            "human login required: wefton login openai.codex"
        );
        assert_eq!(
            human_login_required("x; touch /tmp/bad"),
            "human login required: wefton login <runtime-id>"
        );
    }
    #[test]
    fn sandbox_precedence_and_ready_warning() {
        let mut lines = Vec::new();
        let mut say = |s: &str| lines.push(s.to_string());
        let explicit = std::path::Path::new("/explicit");
        let setup = std::path::Path::new("/setup");
        let recorded = std::path::Path::new("/recorded");
        assert_eq!(
            resolve_login_sandbox(Some(explicit), Some(setup), Some(recorded), &mut say).unwrap(),
            explicit
        );
        assert_eq!(
            resolve_login_sandbox(None, Some(setup), Some(recorded), &mut say).unwrap(),
            setup
        );
        assert_eq!(
            resolve_login_sandbox(None, None, Some(recorded), &mut say).unwrap(),
            recorded
        );
        let err = resolve_login_sandbox(None, None, None, &mut say).unwrap_err();
        assert_eq!(
            err.code,
            wefton_foundation::core_error::ErrorCode::InvalidInput
        );
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn login_as_the_model_asks_the_person_with_the_command() {
        login_actor_gate("human:op", "openai.codex").unwrap();
        let error = login_actor_gate("model:atlas", "openai.codex").unwrap_err();
        assert!(
            error.message.contains("wefton login codex"),
            "{}",
            error.message
        );
        assert!(!error.message.is_ascii(), "{}", error.message);
    }
}
