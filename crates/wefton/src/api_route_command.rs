//! `wefton api-route set|list|check|remove`: a person stores an API key and a
//! model route for a provider and checks it under that route’s limits.
//!
//! The key is read from the terminal without echo, or from stdin. It goes to
//! the Linux user keyring, which sandboxed agents cannot call. The route
//! record holds no part of it, and no output or error repeats it.
//!
//! `set` stores the key a pi turn uses through its relay. `check` probes
//! the provider through the same gateway and token accounts.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::{
    GlobalContext,
    flags::{
        API_ROUTE_CHECK, API_ROUTE_LIST, API_ROUTE_REMOVE, API_ROUTE_ROUTE_ADD,
        API_ROUTE_ROUTE_LIMITS, API_ROUTE_ROUTE_ORDER, API_ROUTE_ROUTE_REMOVE, API_ROUTE_SET,
    },
};
use wefton_feature_ports::models::{ModelService, SpawnCatalogEntry, SpawnModelPolicy};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_gateway::budget::TurnBudget;
use wefton_host_state::run_locks::{self, RunLock, TakeError};
use wefton_host_state::signin_store::{
    ApiKeyringOperation, api_keyring_operation, read_named_api_key,
};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StorePort, StoredRecord,
};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
#[cfg(test)]
use wefton_storage::st_store::{FileStoreOptions, open_file_store};
use wefton_usage::api_route::{
    self, ALL_KEYS, LISTS as ROUTE_LISTS, Limit, MAX_ENTRIES as MAX_ROUTE_ENTRIES,
    PROVIDERS as ROUTES, Route, model_ok as entry_model_ok, name_ok as route_name_ok,
    stored_entries,
};

use crate::app_entry::n01_status::{
    agents_line, limit_json, own_key_agents, route_json, route_lines, routes_message,
};
use crate::app_entry::turn_relay::{self, Entry, StoredBooks};
use crate::n01_commands::shared::{Flags, io_failure};

const MAX_KEY_BYTES: usize = 8192;
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
fn fail(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            (
                "message_zh_tw".to_string(),
                JsonValue::String(zh.to_string()),
            ),
        ]
        .into(),
    }
}

fn usage() -> WeftonError {
    fail(
        ErrorCode::InvalidInput,
        "usage_error",
        "use: wefton api-route set --provider <id> [--model <id>] [--base-url <url>] | list | check --provider <id> | remove --provider <id> | route-add --route <name> --provider <id> [--model <id>] [--position <n>] [--api <form>] | route-remove --route <name> --provider <id> [--model <id>] | route-order --route <name> --provider <id> [--model <id>] --position <n> | route-limits --route <name> [--turn-tokens <n|off>] [--day-tokens <n|off>]; changes and checks require --actor human:<name> [--json]",
        "請使用上列指令格式",
    )
}

fn not_configured(provider: &str) -> WeftonError {
    missing_key(provider, None)
}

fn missing_key(provider: &str, route: Option<(&str, &str)>) -> WeftonError {
    let mut set = wefton_foundation::next_command::PrintedCommand::wefton(&["api-route", "set"])
        .flag("provider", provider);
    // A known provider can also use a custom endpoint. Restoring the key
    // after reboot must not silently switch it back to the vendor.
    if let Some((url, model)) = route {
        set = set.flag("base-url", url).flag("model", model);
    }
    let set = set.flag_raw("actor", "human:<name>");
    fail(
        ErrorCode::NotFound,
        "api_route_not_configured",
        &format!("no key is stored for {provider}; a person runs `{set}`"),
        &format!("尚未儲存 {provider} 的金鑰；請由人員執行 `{set}`"),
    )
}

/// No route by that name: the way on is `route-add`, not `set`, which
/// stores a provider key.
fn route_not_configured(route: &str) -> WeftonError {
    let add = wefton_foundation::next_command::PrintedCommand::wefton(&["api-route", "route-add"])
        .flag("route", route)
        .flag_raw("provider", "<id>")
        .flag_raw("actor", "<actor>");
    fail(
        ErrorCode::NotFound,
        "api_route_route_not_configured",
        &format!("no route is named {route}; add its first entry with `{add}`"),
        &format!("沒有名為 {route} 的路由；請執行 `{add}` 新增第一個項目"),
    )
}

/// Typing a key is for a person at the host: the one
/// [`wefton_cli::person::admit_person`] decides.
fn require_person(
    flags: &Flags,
    context: &GlobalContext,
) -> Result<wefton_cli::person::Person, WeftonError> {
    let actor = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .ok_or_else(crate::context_defaults::missing_actor)?;
    if !context
        .actor
        .as_deref()
        .is_some_and(|a| a.starts_with("agent:"))
        && let Ok(person) =
            wefton_cli::person::admit_person(Some(&actor), context.data_source == "worker-cli")
    {
        return Ok(person);
    }
    Err(fail(
        ErrorCode::Forbidden,
        "api_route_person_only",
        "only a person (--actor human:<name>) on the host may store a key, change or test API routes, not an agent or a sandbox; agents may list routes",
        "只有主機上的人員（--actor human:<name>）可以儲存金鑰、變更或測試路由，代理或沙盒不行；代理只能列出路由",
    ))
}

/// Whether to answer in JSON.
fn json_wanted(flags: &Flags, context: &GlobalContext) -> bool {
    flags.has("json") || context.json_output
}

/// The one answer of a changing command: a JSON object or a line.
fn answer(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
    shown: &Value,
    line: &str,
) -> Result<(), WeftonError> {
    if json_wanted(flags, context) {
        writeln!(out, "{shown}")
    } else {
        writeln!(out, "{line}")
    }
    .map_err(io_failure)
}

/// Publish the key slot, address and audit obligation in one transaction.
fn commit_provider(
    store: &dyn StorePort,
    actor: &str,
    action: &str,
    provider: &str,
    base_url: &str,
    change: AuditedChange,
) -> Result<(), WeftonError> {
    let id = format!("{action}:{provider}:{:032x}", rand::random::<u128>());
    let key = format!(
        "audit.obligation/{}",
        wefton_contracts::runtime_list::hex(id.as_bytes())
    );
    let data = JsonValue::Object(
        [
            ("provider".into(), JsonValue::String(provider.into())),
            ("baseUrl".into(), JsonValue::String(base_url.into())),
            ("outboxKey".into(), JsonValue::String(key.clone())),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &JsonValue::String("machine".into()),
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    store.commit_audited_at_head(
        &[change],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(())
}

fn store(context: &GlobalContext) -> Result<impl StorePort, WeftonError> {
    if !context.data_dir.is_dir() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    crate::app_entry::n01_status::open_store(&context.data_dir, context.data_dir.clone())
}

fn text<'a>(row: &'a StoredRecord, name: &str) -> &'a str {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => value,
        _ => "",
    }
}

/// The keyring's errors name the setup command; a route is stored with this one.
fn own_words(error: WeftonError, provider: &str) -> WeftonError {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) if reason == "apiKeyMissing" => not_configured(provider),
        Some(JsonValue::String(reason)) if reason == "storageUnavailable" => fail(
            ErrorCode::Unsupported,
            "storageUnavailable",
            "the Linux keyring is unavailable; restore access, then run `wefton api-route set` again",
            "無法使用 Linux 金鑰圈；請恢復存取權，然後重新執行 `wefton api-route set`",
        ),
        Some(JsonValue::String(reason)) if reason == "keyringFull" => {
            let zh = match error.details.get("messageZh") {
                Some(JsonValue::String(zh)) => zh.as_str(),
                _ => "",
            };
            fail(error.code, "keyringFull", &error.message, zh)
        }
        _ => error,
    }
}

/// One shared snapshot while resolving a turn or check, exclusive while
/// editing. Never held over terminal input or a provider request. This also
/// keeps an old reader from seeing a slot reused by a later rotation.
fn route_lock(data: &std::path::Path, edit: bool) -> Result<RunLock, WeftonError> {
    let take = if edit {
        run_locks::take_exclusive_waiting
    } else {
        run_locks::take_shared
    };
    take(data, "api-routes", Duration::from_secs(5)).map_err(|error| match error {
        TakeError::Busy => fail(
            ErrorCode::Conflict,
            "api_route_busy",
            "API routes are being changed. Try again.",
            "API 路由正在變更，請重試。",
        ),
        TakeError::Unsupported => run_locks::lock_unsupported_sentence("wefton api-route"),
        TakeError::Io(error) => io_failure(error),
    })
}

/// The provider row selects one of two names. A killed writer can leave at
/// most one unused key, overwritten on retry and cleared by remove.
fn alternate(row: &StoredRecord) -> bool {
    row.fields.get("alternateKey") == Some(&JsonValue::Bool(true))
}

fn key_name(provider: &str, alternate: bool) -> String {
    let suffix = if alternate { ".next" } else { "" };
    format!("api-route.{provider}{suffix}")
}

fn key_held(data: &std::path::Path, row: &StoredRecord) -> bool {
    api_keyring_operation(
        data,
        &key_name(&row.id, alternate(row)),
        ApiKeyringOperation::Status,
    )
    .unwrap_or(false)
}

/// A provider is itself a route. A list alone, or a provider whose
/// active key has disappeared, cannot supply Pi's sign-in.
pub(crate) fn pi_key_present(data: &std::path::Path) -> bool {
    let Ok(store) = crate::app_entry::n01_status::open_store(data, data.to_path_buf()) else {
        return false;
    };
    store.list_page(ROUTES, "", 1024).is_ok_and(|rows| {
        rows.iter().any(|row| {
            route_name_ok(&row.id) && entry_model_ok(text(row, "model")) && key_held(data, row)
        })
    })
}

fn base_url_refused() -> WeftonError {
    fail(
        ErrorCode::InvalidInput,
        "api_route_base_url_unsupported",
        "the address must be https (http only for this machine), without a user name, query or fragment",
        "位址必須使用 https（僅本機可用 http），且不得含使用者名稱、查詢或片段",
    )
}

/// JSON string escapes undone, so that a key echoed in escaped form is seen.
fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('u') => {
                let code: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32);
                out.push(code.unwrap_or('?'));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The provider's own words for the person who asked for them with `check`:
/// one direct request (not through the relay, which says only our sentence),
/// read with a limit, escaped for the terminal. `None` when the provider
/// cannot be asked at all. Printed on the terminal only, never into the
/// returned error, a log, a notice, or an agent's prompt.
fn provider_own_words(
    _consent: crate::app_entry::paid_models::PaidConsent,
    entry: &Entry<'_>,
    api: &str,
    budget: &Arc<TurnBudget>,
) -> Option<String> {
    use wefton_gateway::config::ApiFormat;
    let Entry {
        base_url,
        provider,
        model,
        key,
    } = *entry;
    let mut base = reqwest::Url::parse(base_url).ok()?;
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    let url = base
        .join(if api == "anthropic" {
            "messages"
        } else {
            "chat/completions"
        })
        .ok()?;
    let body = json!({"model": model, "max_tokens": 16,
        "messages": [{"role": "user", "content": "hi"}]})
    .to_string();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let words = runtime.block_on(async {
        let mut request = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?
            .post(url)
            .header("content-type", "application/json")
            .timeout(CHECK_TIMEOUT);
        if api == "anthropic" {
            request = request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
        } else {
            request = request.bearer_auth(key);
        }
        let free = wefton_model_rules::gateway_oxllm::free_model(provider, model);
        let (attempt, allowed, _) = budget
            .begin_attempt(provider, model, body.len() as u64 / 3, 16, free)
            .ok()?;
        if allowed < 16 {
            return None;
        }
        attempt.sent();
        let mut response = match request.body(body).send().await {
            Ok(response) => response,
            Err(error) => {
                if error.is_connect() {
                    attempt.unsent();
                }
                return None;
            }
        };
        attempt.status(response.status().as_u16());
        // Enough for the shown words; the rest is never read.
        let mut buf = Vec::new();
        while buf.len() < 8192 {
            match response.chunk().await {
                Ok(Some(piece)) => {
                    attempt.answer_bytes(piece.len() as u64);
                    buf.extend_from_slice(&piece[..piece.len().min(8192 - buf.len())]);
                }
                Ok(None) => {
                    attempt.complete();
                    break;
                }
                Err(_) => break,
            }
        }
        let format = if api == "anthropic" {
            ApiFormat::Anthropic
        } else {
            ApiFormat::Openai
        };
        if let Ok(answer) = serde_json::from_slice(&buf) {
            if let Some(usage) = wefton_gateway::routes::diagnostic_usage(&answer, format) {
                attempt.usage(usage);
            }
        } else {
            attempt.unreadable();
        }
        Some(String::from_utf8_lossy(&buf).into_owned())
    })?;
    Some(provider_words(&words, key))
}

/// What the provider said, through the secret filter; nothing of it when the
/// key can still be read out of it.
fn provider_words(body: &str, key: &str) -> String {
    let mut decoded = body.replace(key, "[key]");
    for _ in 0..4 {
        if decoded.contains(key) {
            return "(not shown: it repeats the key / 不顯示：其中含有金鑰)".to_owned();
        }
        decoded = unescaped(&decoded);
    }
    let mut held = wefton_foundation::redact::held_value_registry();
    let forms = wefton_gateway::routes::key_forms(key);
    for form in &forms {
        wefton_foundation::redact::register_held_value(&mut held, form);
    }
    let words: String =
        wefton_foundation::redact::scrub_secrets(&body.replace(key, "[key]"), &held)
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            .collect();
    let mut plain = words.clone();
    // Each pass undoes one level of quoting; answers are nested at most twice.
    for _ in 0..4 {
        if forms
            .iter()
            .any(|form| !form.is_empty() && plain.contains(form))
        {
            return "(not shown: it repeats the key / 不顯示：其中含有金鑰)".to_owned();
        }
        plain = unescaped(&plain);
    }
    words.chars().take(300).collect()
}

/// An https address, or http to this machine only.
fn checked_base_url(value: &str) -> Result<String, WeftonError> {
    let refused = base_url_refused;
    let url = reqwest::Url::parse(value).map_err(|_| refused())?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && local);
    if !scheme_ok
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(refused());
    }
    let mut url = url.to_string();
    if !url.ends_with('/') {
        url.push('/');
    }
    Ok(url)
}

struct Key(Vec<u8>);

impl Drop for Key {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&self.0);
    }
}

/// The key from the terminal without echo, or all of stdin. One trailing
/// newline is dropped.
fn read_key(prompt: &mut dyn Write) -> Result<Key, WeftonError> {
    let invalid = || {
        fail(
            ErrorCode::InvalidInput,
            "api_route_key_invalid",
            "give a nonempty key of at most 8192 bytes without control characters",
            "請提供非空、最多 8192 位元組且不含控制字元的金鑰",
        )
    };
    let stdin = std::io::stdin();
    let mut key = Key(Vec::new());
    let limit = MAX_KEY_BYTES as u64 + 2;
    if stdin.is_terminal() {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
        let shown = tcgetattr(&stdin).map_err(|_| invalid())?;
        let mut hidden = shown.clone();
        hidden.local_modes.remove(LocalModes::ECHO);
        tcsetattr(&stdin, OptionalActions::Flush, &hidden).map_err(|_| invalid())?;
        let _ = write!(prompt, "API key / API 金鑰: ");
        let _ = prompt.flush();
        let read = stdin.lock().take(limit).read_until(b'\n', &mut key.0);
        let _ = tcsetattr(&stdin, OptionalActions::Flush, &shown);
        let _ = writeln!(prompt);
        read.map_err(|_| invalid())?;
    } else {
        stdin
            .lock()
            .take(limit)
            .read_to_end(&mut key.0)
            .map_err(|_| invalid())?;
    }
    if key.0.last() == Some(&b'\n') {
        key.0.pop();
        if key.0.last() == Some(&b'\r') {
            key.0.pop();
        }
    }
    let ok = (1..=MAX_KEY_BYTES).contains(&key.0.len())
        && std::str::from_utf8(&key.0)
            .is_ok_and(|text| !text.trim().is_empty() && !text.chars().any(char::is_control));
    if ok { Ok(key) } else { Err(invalid()) }
}

fn provider_row(
    provider: &str,
) -> Result<Option<wefton_model_rules::gateway_oxllm::ProviderRow>, WeftonError> {
    Ok(wefton_model_rules::gateway_oxllm::provider_table()?
        .into_iter()
        .find(|row| row.id == provider))
}

/// One catalog row per stored route: for pi a route IS a model name,
/// so spawn and dispatch validate `--model <route>` against these rows.
/// Sorted, so the single-route default is stable. The rows carry the
/// short cli (`pi`), the one name the look uses: the vendor list's rows
/// carry it too, so a stored route never hides a listed pi model from
/// the namespace the launch reads. An unreadable store yields no rows:
/// routes are pi-only, and a pi-only failure must not break dispatch
/// for the other runtimes (the turn itself stays loud).
pub(crate) fn pi_route_rows(data_dir: &std::path::Path) -> Vec<SpawnCatalogEntry> {
    pi_catalog_rows(data_dir, "pi")
}

fn pi_catalog_rows(data_dir: &std::path::Path, runtime: &'static str) -> Vec<SpawnCatalogEntry> {
    let Ok(store) = crate::app_entry::n01_status::open_store(data_dir, data_dir.to_path_buf())
    else {
        return Vec::new();
    };
    let Ok(routes) = api_route::all_bounded(&store, 1024) else {
        return Vec::new();
    };
    // A named list outlives a removed provider, so a route counts only
    // when a stored provider backs it: a single route is its
    // provider's own row, a list needs one live entry. Otherwise a
    // stale list would read as a pi sign-in.
    let live: std::collections::BTreeSet<&str> = routes
        .iter()
        .filter(|route| route.single)
        .map(|route| route.name.as_str())
        .collect();
    routes
        .iter()
        .filter(|route| {
            route.single
                || route
                    .entries
                    .iter()
                    .any(|(provider, _)| live.contains(provider.as_str()))
        })
        .map(|route| SpawnCatalogEntry {
            model: route.name.clone(),
            runtime: runtime.to_owned(),
            cli_id: None,
            efforts: Vec::new(),
            tier: None,
        })
        .collect()
}

/// The model service with the pi route rows appended to its spawn
/// policy. Everything else delegates untouched.
pub(crate) struct PiRouteModels {
    inner: std::sync::Arc<dyn ModelService>,
    data_dir: std::path::PathBuf,
}

impl PiRouteModels {
    pub(crate) fn wrap(
        inner: std::sync::Arc<dyn ModelService>,
        data_dir: std::path::PathBuf,
    ) -> Self {
        Self { inner, data_dir }
    }

    fn append_routes(
        catalog: &mut Vec<SpawnCatalogEntry>,
        rows: impl IntoIterator<Item = SpawnCatalogEntry>,
    ) {
        for row in rows {
            if !catalog
                .iter()
                .any(|entry| entry.runtime == row.runtime && entry.model == row.model)
            {
                catalog.push(row);
            }
        }
    }
}

impl ModelService for PiRouteModels {
    fn fresh_runtime_catalog(
        &self,
        runtime: &str,
    ) -> Option<wefton_feature_ports::models::FreshRuntimeCatalog> {
        self.inner.fresh_runtime_catalog(runtime)
    }
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        self.inner.catalog()
    }
    fn catalog_is_old(&self) -> bool {
        self.inner.catalog_is_old()
    }
    fn seat_model_catalog(
        &self,
        runtime: &str,
    ) -> Result<wefton_feature_ports::models::SeatModelCatalog, WeftonError> {
        let mut snapshot = self.inner.seat_model_catalog(runtime)?;
        for row in pi_route_rows(&self.data_dir)
            .into_iter()
            .map(|row| row.into_launch_row())
        {
            if !snapshot
                .offered
                .iter()
                .any(|entry| entry.namespace == row.namespace && entry.model == row.model)
            {
                snapshot.offered.push(row);
            }
        }
        Ok(snapshot)
    }
    fn stored_spawn_catalog(&self) -> Result<Vec<SpawnCatalogEntry>, WeftonError> {
        let mut catalog = self.inner.stored_spawn_catalog()?;
        Self::append_routes(&mut catalog, pi_catalog_rows(&self.data_dir, "pi.pi"));
        Ok(catalog)
    }
    fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
        let mut policy = self.inner.spawn_model_policy()?;
        Self::append_routes(&mut policy.catalog, pi_route_rows(&self.data_dir));
        Ok(policy)
    }
    fn provider_identity(
        &self,
        provider_id: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        self.inner.provider_identity(provider_id)
    }
    fn route(
        &self,
        model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        self.inner.route(model_id)
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        self.inner.cost_policy()
    }
    fn sync(
        &self,
        request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        self.inner.sync(request)
    }
    fn sync_updated_runtime(
        &self,
        runtime: &wefton_feature_ports::plugins::ManifestEntry,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        self.inner.sync_updated_runtime(runtime)
    }
    fn preview_sync(
        &self,
        project_id: Option<&str>,
        actor: &str,
        dry_run: bool,
    ) -> Result<wefton_feature_ports::models::ModelSyncReport, WeftonError> {
        self.inner.preview_sync(project_id, actor, dry_run)
    }
    fn model_policy(&self, project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
        self.inner.model_policy(project_id)
    }
}

fn provider_flag(flags: &Flags) -> Result<&str, WeftonError> {
    let provider = flags.value("provider").ok_or_else(usage)?;
    if !route_name_ok(provider) {
        return Err(usage());
    }
    Ok(provider)
}

fn set(flags: &Flags, context: &GlobalContext, out: &mut dyn Write) -> Result<(), WeftonError> {
    let person = require_person(flags, context)?;
    let provider = provider_flag(flags)?;
    let known = provider_row(provider)?;
    let base_url = match (flags.value("base-url"), &known) {
        (Some(url), _) => checked_base_url(url)?,
        (None, Some(row)) => row.base_url.clone(),
        (None, None) => {
            return Err(fail(
                ErrorCode::InvalidInput,
                "api_route_base_url_required",
                "an unknown provider needs --base-url <url>",
                "未知的供應商需要 --base-url <url>",
            ));
        }
    };
    let model = flags
        .value("model")
        .map(str::to_owned)
        .or_else(|| known.as_ref().map(|row| row.default_model.clone()))
        .filter(|model| entry_model_ok(model))
        .ok_or_else(usage)?;
    let store = store(context)?;
    if store.get(ROUTE_LISTS, provider)?.is_some() || api_route::canonical(provider) == ALL_KEYS {
        return Err(name_taken(provider));
    }
    let mut prompt = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
    let key = read_key(&mut prompt)?;
    let edit = route_lock(&context.data_dir, true)?;
    let state = crate::web_fetch::open_state_ports(&context.data_dir)?;
    let store = state.store();
    if store.get(ROUTE_LISTS, provider)?.is_some() {
        return Err(name_taken(provider));
    }
    // Never paste over a live key. If the process dies before publication,
    // the previous address still selects exactly its previous key.
    let old = store.get(ROUTES, provider)?;
    let slot = old.as_ref().is_some_and(|row| !alternate(row));
    let name = key_name(provider, slot);
    let mut fields = old
        .as_ref()
        .map(|row| row.fields.clone())
        .unwrap_or_default();
    if fields.get("baseUrl") != Some(&JsonValue::String(base_url.clone())) {
        fields.remove("reportsCachedInput");
    }
    fields.insert("baseUrl".into(), JsonValue::String(base_url.clone()));
    fields.insert("model".into(), JsonValue::String(model.clone()));
    fields.insert("alternateKey".into(), JsonValue::Bool(slot));
    let change = match old {
        Some(row) => AuditedChange::Replace {
            collection: ROUTES.into(),
            record: StoredRecord { fields, ..row },
        },
        None => AuditedChange::Insert {
            collection: ROUTES.into(),
            record: InsertRecord {
                id: provider.into(),
                fields,
            },
        },
    };
    api_keyring_operation(&context.data_dir, &name, ApiKeyringOperation::Paste(&key.0))
        .map_err(|error| own_words(error, provider))?;
    let published = commit_provider(
        store,
        person.actor(),
        "api-route.set",
        provider,
        &base_url,
        change,
    );
    // A commit error may come after publication. Only discard a key when
    // the store confirms which slot is live.
    if let Ok(row) = store.get(ROUTES, provider) {
        let unused = row.as_ref().map_or(slot, |row| !alternate(row));
        api_keyring_operation(
            &context.data_dir,
            &key_name(provider, unused),
            ApiKeyringOperation::Delete,
        )
        .map_err(|error| own_words(error, provider))?;
    }
    published?;
    drop(edit);
    // A stored key is not the paid Yes; the answer names the line that is.
    let mut shown = json!({"provider": provider, "model": model, "baseUrl": base_url});
    let mut line = format!("route stored / 已儲存路由: provider={provider} model={model}");
    if crate::app_entry::paid_models::stored_consent(&context.data_dir).is_none() {
        let setup = crate::app_entry::paid_models::setup_pi_line(&context.data_dir);
        shown["next"] = Value::String(setup.clone());
        line.push_str(&format!(
            " Next: run `{setup}` in a terminal and answer y. / 下一步：在終端機執行 `{setup}` 並回答 y。"
        ));
    }
    answer(flags, context, out, &shown, &line)
}

/// A named route and a stored key never share a name: one name has one day
/// account and one pair of limits.
fn name_taken(name: &str) -> WeftonError {
    fail(
        ErrorCode::InvalidInput,
        "api_route_name_taken",
        &format!("the name {name} is already in use; choose another one"),
        &format!("名稱 {name} 已被使用；請改用其他名稱"),
    )
}

fn route_flag(flags: &Flags) -> Result<&str, WeftonError> {
    let route = flags.value("route").ok_or_else(usage)?;
    if !route_name_ok(route) {
        return Err(usage());
    }
    Ok(api_route::canonical(route))
}

fn position_flag(flags: &Flags, required: bool) -> Result<Option<usize>, WeftonError> {
    let Some(text) = flags.value("position") else {
        if required {
            return Err(usage());
        }
        return Ok(None);
    };
    match text.parse::<usize>() {
        Ok(at) if (1..=MAX_ROUTE_ENTRIES + 1).contains(&at) => Ok(Some(at)),
        _ => Err(usage()),
    }
}

fn api_flag(flags: &Flags) -> Result<Option<String>, WeftonError> {
    let Some(api) = flags.value("api") else {
        return Ok(None);
    };
    if ["openai-chat", "openai-responses", "anthropic-messages"].contains(&api) {
        Ok(Some(api.to_owned()))
    } else {
        Err(usage())
    }
}

/// The model for a new entry: the flag, the stored provider's model, or
/// the provider table's default.
fn entry_model(
    flags: &Flags,
    provider: &str,
    store: &dyn StorePort,
) -> Result<String, WeftonError> {
    if let Some(model) = flags.value("model") {
        if entry_model_ok(model) {
            return Ok(model.to_owned());
        }
        return Err(usage());
    }
    if let Some(row) = store.get(ROUTES, provider)?
        && entry_model_ok(text(&row, "model"))
    {
        return Ok(text(&row, "model").to_owned());
    }
    if let Some(known) = provider_row(provider)?
        && entry_model_ok(&known.default_model)
    {
        return Ok(known.default_model);
    }
    Err(fail(
        ErrorCode::InvalidInput,
        "api_route_model_required",
        "an unknown provider needs --model <id>",
        "未知的供應商需要 --model <id>",
    ))
}

fn write_route_list(
    store: &dyn StorePort,
    name: &str,
    fields: std::collections::BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    if store.get(ROUTE_LISTS, name)?.is_some() {
        store.update(ROUTE_LISTS, name, None, &mut |row| {
            row.fields = fields.clone();
            Ok(Some(row.clone()))
        })?;
    } else {
        store.insert(
            ROUTE_LISTS,
            &InsertRecord {
                id: name.to_owned(),
                fields,
            },
        )?;
    }
    Ok(())
}

fn route_audit(
    context: &GlobalContext,
    actor: &str,
    action: &str,
    route: &str,
    provider: &str,
) -> Result<(), WeftonError> {
    let audit = open_audit_log(AuditLogOptions {
        file: context.data_dir.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let data = JsonValue::Object(
        [
            ("route".into(), JsonValue::String(route.into())),
            ("provider".into(), JsonValue::String(provider.into())),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &JsonValue::String("machine".into()),
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    audit.append(&event, &mut |_| {})?;
    Ok(())
}

fn route_add(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let actor = require_person(flags, context)?.actor().to_owned();
    crate::app_entry::paid_models::check(
        crate::app_entry::paid_models::stored_consent(&context.data_dir),
        &context.data_dir,
        None,
    )?;
    let _edit = route_lock(&context.data_dir, true)?;
    let route = route_flag(flags)?;
    let provider = provider_flag(flags)?;
    if provider_row(provider)?.is_none() {
        let store = store(context)?;
        if store.get(ROUTES, provider)?.is_none() {
            return Err(fail(
                ErrorCode::NotFound,
                "api_route_unknown_provider",
                &format!(
                    "unknown provider {provider}; store its key first with `{set}`",
                    set = wefton_foundation::next_command::PrintedCommand::wefton(&[
                        "api-route",
                        "set",
                    ])
                    .flag("provider", provider)
                    .flag_raw("actor", "human:<name>"),
                ),
                &format!(
                    "未知的供應商 {provider}；請先由人員執行 `{set}` 儲存其金鑰",
                    set = wefton_foundation::next_command::PrintedCommand::wefton(&[
                        "api-route",
                        "set",
                    ])
                    .flag("provider", provider)
                    .flag_raw("actor", "human:<name>"),
                ),
            ));
        }
    }
    let store = store(context)?;
    if route == ALL_KEYS || provider_row(route)?.is_some() || store.get(ROUTES, route)?.is_some() {
        return Err(name_taken(route));
    }
    let model = entry_model(flags, provider, &store)?;
    let mut entries = match store.get(ROUTE_LISTS, route)? {
        Some(row) => stored_entries(&row)?,
        None => Vec::new(),
    };
    if entries
        .iter()
        .any(|(kept_provider, kept_model)| kept_provider == provider && kept_model == &model)
    {
        return Err(fail(
            ErrorCode::InvalidInput,
            "api_route_entry_duplicate",
            &format!("route {route} already holds {provider}/{model}; every entry is added once"),
            &format!("路由 {route} 已有 {provider}/{model}；每個項目只能新增一次"),
        ));
    }
    if entries.len() >= MAX_ROUTE_ENTRIES {
        return Err(fail(
            ErrorCode::InvalidInput,
            "api_route_list_full",
            "the route already holds the most entries it may",
            "此路由已有最多可容納的項目數",
        ));
    }
    let at = position_flag(flags, false)?.unwrap_or(entries.len() + 1);
    if at > entries.len() + 1 {
        return Err(usage());
    }
    entries.insert(at - 1, (provider.to_owned(), model.clone()));
    let mut fields = match store.get(ROUTE_LISTS, route)? {
        Some(row) => row.fields.clone(),
        None => std::collections::BTreeMap::new(),
    };
    fields.insert(
        "entries".to_string(),
        JsonValue::Array(
            entries
                .iter()
                .map(|(provider, model)| {
                    JsonValue::Object(
                        [
                            ("provider".to_string(), JsonValue::String(provider.clone())),
                            ("model".to_string(), JsonValue::String(model.clone())),
                        ]
                        .into(),
                    )
                })
                .collect(),
        ),
    );
    if let Some(api) = api_flag(flags)? {
        fields.insert("api".to_string(), JsonValue::String(api));
    }
    write_route_list(&store, route, fields)?;
    route_audit(context, &actor, "api-route.route-add", route, provider)?;
    answer(
        flags,
        context,
        out,
        &json!({
            "route": route,
            "position": at,
            "provider": provider,
            "model": model,
        }),
        &format!(
            "route entry added / 已新增路由項目: route={route} position={at} provider={provider} model={model}"
        ),
    )
}

fn route_remove(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let actor = require_person(flags, context)?.actor().to_owned();
    let _edit = route_lock(&context.data_dir, true)?;
    let route = route_flag(flags)?;
    let provider = provider_flag(flags)?;
    let model = flags.value("model");
    if let Some(model) = model
        && !entry_model_ok(model)
    {
        return Err(usage());
    }
    let store = store(context)?;
    let Some(row) = store.get(ROUTE_LISTS, route)? else {
        return Err(route_not_configured(route));
    };
    let entries = stored_entries(&row)?;
    let before = entries.len();
    let kept: Vec<(String, String)> = entries
        .into_iter()
        .filter(|(kept_provider, kept_model)| {
            kept_provider != provider || model.is_some_and(|model| kept_model != model)
        })
        .collect();
    let removed = before - kept.len();
    if removed == 0 {
        return Err(fail(
            ErrorCode::NotFound,
            "api_route_entry_not_found",
            &format!("route {route} holds no entry for provider {provider}"),
            &format!("路由 {route} 沒有供應商 {provider} 的項目"),
        ));
    }
    // Taking away the last entry keeps the route: its limits and what
    // was used stay for the entries the person adds next.
    let mut fields = row.fields.clone();
    fields.insert(
        "entries".to_string(),
        JsonValue::Array(
            kept.iter()
                .map(|(provider, model)| {
                    JsonValue::Object(
                        [
                            ("provider".to_string(), JsonValue::String(provider.clone())),
                            ("model".to_string(), JsonValue::String(model.clone())),
                        ]
                        .into(),
                    )
                })
                .collect(),
        ),
    );
    write_route_list(&store, route, fields)?;
    route_audit(context, &actor, "api-route.route-remove", route, provider)?;
    answer(
        flags,
        context,
        out,
        &json!({
            "route": route,
            "provider": provider,
            "removed": removed,
        }),
        &format!(
            "route entry removed / 已移除路由項目: route={route} provider={provider} removed={removed}"
        ),
    )
}

fn route_order(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let actor = require_person(flags, context)?.actor().to_owned();
    crate::app_entry::paid_models::check(
        crate::app_entry::paid_models::stored_consent(&context.data_dir),
        &context.data_dir,
        None,
    )?;
    let _edit = route_lock(&context.data_dir, true)?;
    let route = route_flag(flags)?;
    let provider = provider_flag(flags)?;
    let model = flags.value("model");
    if let Some(model) = model
        && !entry_model_ok(model)
    {
        return Err(usage());
    }
    let at = position_flag(flags, true)?.unwrap_or(1);
    let store = store(context)?;
    let Some(row) = store.get(ROUTE_LISTS, route)? else {
        return Err(route_not_configured(route));
    };
    let entries = stored_entries(&row)?;
    let matches: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, (kept_provider, kept_model))| {
            *kept_provider == provider && model.is_none_or(|model| *kept_model == model)
        })
        .map(|(index, _)| index)
        .collect();
    if matches.is_empty() {
        return Err(fail(
            ErrorCode::NotFound,
            "api_route_entry_not_found",
            &format!("route {route} holds no entry for provider {provider}"),
            &format!("路由 {route} 沒有供應商 {provider} 的項目"),
        ));
    }
    if matches.len() > 1 {
        return Err(fail(
            ErrorCode::InvalidInput,
            "api_route_entry_ambiguous",
            &format!(
                "route {route} holds {} entries for provider {provider}; name one with --model <id>",
                matches.len()
            ),
            &format!(
                "路由 {route} 有 {} 個供應商 {provider} 的項目；請以 --model <id> 指定其一",
                matches.len()
            ),
        ));
    }
    let mut entries = entries;
    let entry = entries.remove(matches[0]);
    let at = at.min(entries.len() + 1);
    entries.insert(at - 1, entry);
    let mut fields = row.fields.clone();
    fields.insert(
        "entries".to_string(),
        JsonValue::Array(
            entries
                .iter()
                .map(|(provider, model)| {
                    JsonValue::Object(
                        [
                            ("provider".to_string(), JsonValue::String(provider.clone())),
                            ("model".to_string(), JsonValue::String(model.clone())),
                        ]
                        .into(),
                    )
                })
                .collect(),
        ),
    );
    write_route_list(&store, route, fields)?;
    route_audit(context, &actor, "api-route.route-order", route, provider)?;
    answer(
        flags,
        context,
        out,
        &json!({
            "route": route,
            "provider": provider,
            "position": at,
        }),
        &format!(
            "route entry moved / 已移動路由項目: route={route} provider={provider} position={at}"
        ),
    )
}

/// A --turn-tokens/--day-tokens value: a positive number or `off`.
fn limit_flag(flags: &Flags, name: &str) -> Result<Option<Limit>, WeftonError> {
    let Some(text) = flags.value(name) else {
        return Ok(None);
    };
    Limit::parse(text).map(Some).ok_or_else(|| {
        fail(
            ErrorCode::InvalidInput,
            "api_route_limit_invalid",
            &format!("--{name} takes a positive number of tokens or the word off"),
            &format!("--{name} 請給正整數的 token 數，或寫 off 表示關閉"),
        )
    })
}

/// Bring every route's hold in line with its limits now.
fn refresh_holds(context: &GlobalContext) -> Result<(), WeftonError> {
    crate::n01_commands::shared::with_services(context, None, |set, _| {
        let (state, execution) = crate::n01_commands::shared::inputs_of(set)?;
        let now_ms = execution
            .clock
            .now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        let barrier = context.data_dir.join("locks/audit-obligations.lock");
        let elapsed = execution.clock.elapsed_origin();
        let mut budget = wefton_state_ports::audit::AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 64,
            max_steps: 512,
            max_elapsed: Duration::from_secs(10),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let mut relay = || {
            wefton_state_ports::audit::relay_audit_obligations(
                state.state.as_ref(),
                &barrier,
                None,
                &wefton_foundation::redact::held_value_registry(),
                &mut budget,
                elapsed.as_ref(),
            )
        };
        api_route::refresh_all(state.state.store(), now_ms, &mut relay)
    })
}

/// Show a route's token limits, or set them. A higher limit lets the work that
/// waits for it go on at once: the holds are brought in line here.
fn route_limits(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let name = route_flag(flags)?;
    let turn = limit_flag(flags, "turn-tokens")?;
    let day = limit_flag(flags, "day-tokens")?;
    let changes = turn.is_some() || day.is_some();
    let actor = changes
        .then(|| require_person(flags, context).map(|person| person.actor().to_owned()))
        .transpose()?;
    let store = store(context)?;
    if let Some(actor) = actor {
        let edit = route_lock(&context.data_dir, true)?;
        api_route::set_limits(&store, name, turn, day)?
            .ok_or_else(|| route_not_configured(name))?;
        route_audit(context, &actor, "api-route.route-limits", name, "")?;
        drop(edit);
        // The runner does the same at its next look; here it takes effect at
        // once, and a failure of it does not undo the new limit.
        let _ = refresh_holds(context);
    }
    let route = api_route::load(&store, name)?.ok_or_else(|| route_not_configured(name))?;
    let mut shown = route_json(&store, &route)?;
    shown["route"] = name.into();
    shown["changed"] = changes.into();
    if json_wanted(flags, context) {
        return writeln!(out, "{shown}").map_err(io_failure);
    }
    if changes {
        writeln!(out, "route limits set / 已設定路由上限").map_err(io_failure)?;
    }
    for (en, zh) in route_lines(&shown) {
        writeln!(out, "{en} / {zh}").map_err(io_failure)?;
    }
    Ok(())
}

/// One entry's health for `list`: well, waiting until a unix time with a
/// reason, or off with a reason.
struct EntryHealthView {
    state: &'static str,
    until: Option<u64>,
    reason: String,
}

/// The health of one entry: static config first (a route cannot serve
/// without its provider record and key), then the persisted notes of the
/// last turns, where an expired wait counts as well again.
fn entry_health(
    store: &dyn StorePort,
    data_dir: &std::path::Path,
    route: &str,
    provider: &str,
    model: &str,
) -> EntryHealthView {
    let held = store
        .get(ROUTES, provider)
        .ok()
        .flatten()
        .is_some_and(|row| key_held(data_dir, &row));
    entry_health_with(store, route, provider, model, held)
}

/// [`entry_health`] with the keyring answer given: the keyring is the
/// host's, so tests name what it would say.
fn entry_health_with(
    store: &dyn StorePort,
    route: &str,
    provider: &str,
    model: &str,
    key_held: bool,
) -> EntryHealthView {
    let off = |reason: &str| EntryHealthView {
        state: "off",
        until: None,
        reason: reason.to_string(),
    };
    if store.get(ROUTES, provider).ok().flatten().is_none() {
        let known = wefton_model_rules::gateway_oxllm::provider_table()
            .map(|table| table.iter().any(|row| row.id == provider))
            .unwrap_or(false);
        if known {
            return off("no key stored");
        }
        return off("unknown provider");
    }
    if !key_held {
        return off("no key stored");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut waiting: Option<(u64, String)> = None;
    // A persisted "off" is terminal and wins over a wait; a note for this
    // exact model wins over a provider-wide one.
    let mut off_note: Option<(bool, String)> = None;
    if let Ok(Some(row)) = store.get("api-route-health", route)
        && let Some(JsonValue::Array(notes)) = row.fields.get("entries")
    {
        for note in notes {
            let JsonValue::Object(fields) = note else {
                continue;
            };
            let cell = |name: &str| match fields.get(name) {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            if cell("provider") != Some(provider) {
                continue;
            }
            // A provider-wide note (empty model) covers every entry of it.
            if !cell("model").is_none_or(|seen| seen.is_empty() || seen == model) {
                continue;
            }
            let exact = cell("model").is_some_and(|seen| seen == model);
            if cell("state") == Some("off") {
                let reason = cell("reason").unwrap_or("off").to_owned();
                if off_note
                    .as_ref()
                    .is_none_or(|(kept_exact, _)| exact || !kept_exact)
                {
                    off_note = Some((exact, reason));
                }
                continue;
            }
            if cell("state") != Some("waiting") {
                continue;
            }
            let until = match fields.get("until") {
                Some(JsonValue::Number(JsonNumber::Unsigned(until))) => *until,
                _ => 0,
            };
            if until <= now {
                continue;
            }
            let reason = cell("reason").unwrap_or("waiting").to_owned();
            // An entry must outlast both the provider and model holds.
            if waiting.as_ref().is_none_or(|(held, _)| until > *held) {
                waiting = Some((until, reason));
            }
        }
    }
    if let Some((_, reason)) = off_note {
        return off(&reason);
    }
    match waiting {
        Some((until, reason)) => EntryHealthView {
            state: "waiting",
            until: Some(until),
            reason,
        },
        None => EntryHealthView {
            state: "well",
            until: None,
            reason: String::new(),
        },
    }
}

/// Every stored key and every route, with today's numbers and the health of
/// each entry. Reads only.
fn list(flags: &Flags, context: &GlobalContext, out: &mut dyn Write) -> Result<(), WeftonError> {
    let store = store(context)?;
    let agents = own_key_agents(&context.data_dir);
    let mut routes = Vec::new();
    for route in api_route::all_bounded(&store, 1024)? {
        let mut shown = route_json(&store, &route)?;
        for (entry, (provider, model)) in shown["entries"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .zip(&route.entries)
        {
            let seen = entry_health(&store, &context.data_dir, &route.name, provider, model);
            entry["health"] = seen.state.into();
            entry["waitUntil"] = seen.until.into();
            entry["reason"] = seen.reason.into();
        }
        if route.single
            && let Some(row) = store.get(ROUTES, &route.name)?
        {
            shown["baseUrl"] = text(&row, "baseUrl").into();
            shown["keyStored"] = key_held(&context.data_dir, &row).into();
        }
        routes.push(shown);
    }
    let (message, message_zh) = routes_message(&agents);
    if json_wanted(flags, context) {
        return writeln!(
            out,
            "{}",
            json!({
                "routes": routes,
                "agents": agents,
                "message": format!("{message} / {message_zh}"),
            })
        )
        .map_err(io_failure);
    }
    if routes.is_empty() {
        return writeln!(out, "no API routes / 沒有 API 路由").map_err(io_failure);
    }
    let mut lines: Vec<(String, String)> = agents_line(&agents).into_iter().collect();
    for route in &routes {
        lines.extend(route_lines(route));
        if let Some(url) = route["baseUrl"].as_str() {
            let (key, key_zh) = if route["keyStored"] == true {
                ("stored", "已儲存")
            } else {
                ("missing", "尚未儲存")
            };
            lines.push((
                format!("  address {url}, key {key}"),
                format!("  網址 {url}，金鑰{key_zh}"),
            ));
        }
        for entry in route["entries"].as_array().into_iter().flatten() {
            let field = |name: &str| entry[name].as_str().unwrap_or_default();
            let reason = field("reason");
            let until =
                wefton_foundation::local_time::local_text(entry["waitUntil"].as_u64().unwrap_or(0));
            let (health, health_zh) = match field("health") {
                "waiting" => (
                    format!("waiting until {until} ({reason})"),
                    format!("等到 {until}（{}）", reason_zh(reason)),
                ),
                "off" => (
                    format!("off: {reason}"),
                    format!("已關閉：{}", reason_zh(reason)),
                ),
                _ => ("well".to_owned(), "正常".to_owned()),
            };
            let named = format!(
                "  {}. {}/{}",
                entry["position"],
                field("provider"),
                field("model")
            );
            lines.push((format!("{named} {health}"), health_zh));
        }
    }
    lines.push((message, message_zh));
    for (en, zh) in lines {
        writeln!(out, "{en} / {zh}").map_err(io_failure)?;
    }
    Ok(())
}

/// A health reason in Traditional Chinese: ours and the relay's.
fn reason_zh(reason: &str) -> &str {
    match reason {
        "no key stored" => "尚未儲存金鑰",
        "unknown provider" => "未知的供應商",
        "waiting" => "等待中",
        "off" => "已關閉",
        "serving" => "服務中",
        "rate-limited" => "供應商限制速率",
        "circuit open" => "連續失敗，暫停使用",
        _ => "供應商的說明見英文",
    }
}

fn remove(flags: &Flags, context: &GlobalContext, out: &mut dyn Write) -> Result<(), WeftonError> {
    let actor = require_person(flags, context)?.actor().to_owned();
    let provider = provider_flag(flags)?;
    let edit = route_lock(&context.data_dir, true)?;
    let state = crate::web_fetch::open_state_ports(&context.data_dir)?;
    let store = state.store();
    let names = [key_name(provider, false), key_name(provider, true)];
    if let Some(row) = store.get(ROUTES, provider)? {
        commit_provider(
            store,
            &actor,
            "api-route.remove",
            provider,
            text(&row, "baseUrl"),
            AuditedChange::Delete {
                collection: ROUTES.into(),
                id: provider.into(),
                version: row.version,
            },
        )?;
    } else if !names.iter().any(|name| {
        api_keyring_operation(&context.data_dir, name, ApiKeyringOperation::Status).unwrap_or(false)
    }) {
        return Err(not_configured(provider));
    }
    // A retry after a crash between the commit and either unlink comes
    // here even without a row. Neither slot is usable without the row.
    for name in names {
        api_keyring_operation(&context.data_dir, &name, ApiKeyringOperation::Delete)
            .map_err(|error| own_words(error, provider))?;
    }
    drop(edit);
    answer(
        flags,
        context,
        out,
        &json!({"provider": provider, "removed": true}),
        &format!("route and key removed / 已移除路由與金鑰: provider={provider}"),
    )
}

/// One entry of a resolved route, with its key read for this turn.
pub(crate) struct ResolvedEntry {
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) base_url: String,
    key: Key,
}

impl ResolvedEntry {
    pub(crate) fn key(&self) -> Result<&str, WeftonError> {
        std::str::from_utf8(&self.key.0).map_err(|_| not_configured(&self.provider))
    }
}

/// The route `name` and those of its entries whose key can be read, in order.
/// An entry without a key is passed over; with none left the first reason is
/// the answer.
pub(crate) fn resolve_route(
    consent: crate::app_entry::paid_models::PaidConsent,
    data_dir: &std::path::Path,
    name: &str,
) -> Result<(Route, Vec<ResolvedEntry>), WeftonError> {
    let store = crate::app_entry::n01_status::open_store(data_dir, data_dir.to_path_buf())?;
    let _read = route_lock(data_dir, false)?;
    let route = api_route::load(&store, name)?
        .filter(|route| !route.entries.is_empty())
        .ok_or_else(|| not_configured(name))?;
    let mut entries = Vec::with_capacity(route.entries.len());
    let mut first = None;
    for (provider, model) in &route.entries {
        // The address is checked here as at every use, before the key.
        match stored_route(consent, &store, data_dir, provider) {
            Ok((row, key)) => entries.push(ResolvedEntry {
                provider: provider.clone(),
                model: model.clone(),
                base_url: text(&row, "baseUrl").to_owned(),
                key,
            }),
            Err(error) => {
                first.get_or_insert(error);
            }
        }
    }
    match first {
        Some(error) if entries.is_empty() => Err(error),
        _ => Ok((route, entries)),
    }
}

/// The route and key of `provider`; the address is checked here as at every use.
fn stored_route(
    _consent: crate::app_entry::paid_models::PaidConsent,
    store: &dyn StorePort,
    data_dir: &std::path::Path,
    provider: &str,
) -> Result<(StoredRecord, Key), WeftonError> {
    let row = store
        .get(ROUTES, provider)?
        .ok_or_else(|| not_configured(provider))?;
    let base_url = checked_base_url(text(&row, "baseUrl"))?;
    if base_url != text(&row, "baseUrl") {
        return Err(base_url_refused());
    }
    let model = text(&row, "model");
    if !entry_model_ok(model) {
        return Err(usage());
    }
    let missing = || missing_key(provider, Some((&base_url, model)));
    let key = Key(
        read_named_api_key(data_dir, &key_name(provider, alternate(&row)))
            .map_err(|error| match error.details.get("reason") {
                Some(JsonValue::String(reason)) if reason == "apiKeyMissing" => missing(),
                _ => own_words(error, provider),
            })?
            .ok_or_else(missing)?,
    );
    Ok((row, key))
}

/// All the probes of one check share one turn allowance. Like a relay,
/// an interrupted check leaves its open reservations for the next process.
struct CheckBudget {
    books: Arc<StoredBooks>,
    budget: Arc<TurnBudget>,
}

impl CheckBudget {
    fn new(data: &std::path::Path, entry: &Entry<'_>) -> Self {
        let books = Arc::new(StoredBooks::new(data, entry.provider, None));
        let free = wefton_model_rules::gateway_oxllm::free_model(entry.provider, entry.model)
            .then(|| (entry.provider.to_owned(), entry.model.to_owned()))
            .into_iter()
            .collect();
        let budget = Arc::new(
            TurnBudget::on(books.clone())
                .with_free(free)
                .without_busy_retries(),
        );
        Self { books, budget }
    }
}

impl Drop for CheckBudget {
    fn drop(&mut self) {
        self.books.end();
    }
}

fn ask_provider(
    _consent: crate::app_entry::paid_models::PaidConsent,
    entry: &Entry<'_>,
    budget: &Arc<TurnBudget>,
    prompts: &[&str],
) -> Result<Vec<(u16, String)>, WeftonError> {
    let unreachable = || {
        fail(
            ErrorCode::IoError,
            "api_route_check_unreachable",
            "the provider could not be reached",
            "無法連線到供應商",
        )
    };
    let config = turn_relay::route_config(entry.provider, std::slice::from_ref(entry))?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut gateway = crate::app_entry::gateway_host::GatewayHost::new()?.start(config)?;
    gateway.set_budget(budget.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| unreachable())?;
    let answers = runtime.block_on(async {
        // This is our own relay on this machine: no proxy stands between.
        let client = reqwest::Client::builder().no_proxy().build()?;
        let mut answers = Vec::with_capacity(prompts.len());
        for prompt in prompts {
            let mut response = client
                .post(format!("{}/v1/chat/completions", gateway.endpoint()))
                .bearer_auth(gateway.token())
                .header("content-type", "application/json")
                .body(
                    json!({"model": entry.provider, "max_tokens": 16,
                           "messages": [{"role": "user", "content": prompt}]})
                    .to_string(),
                )
                .timeout(CHECK_TIMEOUT)
                .send()
                .await?;
            let status = response.status();
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if body.len().saturating_add(chunk.len())
                    > wefton_gateway::routes::MAX_GATEWAY_USAGE_BYTES
                {
                    return Ok(None);
                }
                body.extend_from_slice(&chunk);
            }
            answers.push((status.as_u16(), String::from_utf8_lossy(&body).into_owned()));
            if !status.is_success() {
                break;
            }
        }
        Ok::<_, reqwest::Error>(Some(answers))
    });
    gateway.stop()?;
    let answers = answers
        .map_err(|_| unreachable())?
        .ok_or_else(unreachable)?;
    if budget.limit_reached().is_some()
        && let Some((_, body)) = answers.last()
    {
        let reason = provider_words(body, entry.key);
        return Err(fail(
            ErrorCode::LimitExceeded,
            "api_route_check_limit",
            &format!("the token limit stopped the check. {reason}"),
            &format!("已達 token 上限，檢查已停止。{reason}"),
        ));
    }
    Ok(answers)
}

/// Whether an answer's usage names cached input: `None` without any usage.
fn names_cached_input(body: &str) -> Option<bool> {
    let body: Value = serde_json::from_str(body).ok()?;
    let usage = body.get("usage").filter(|usage| usage.is_object())?;
    Some(!usage["prompt_tokens_details"]["cached_tokens"].is_null())
}

fn check(flags: &Flags, context: &GlobalContext, out: &mut dyn Write) -> Result<(), WeftonError> {
    require_person(flags, context)?;
    let consent = crate::app_entry::paid_models::check(
        crate::app_entry::paid_models::stored_consent(&context.data_dir),
        &context.data_dir,
        flags.value("project"),
    )?;
    let provider = provider_flag(flags)?;
    let store = store(context)?;
    let (row, key) = {
        let _read = route_lock(&context.data_dir, false)?;
        stored_route(consent, &store, &context.data_dir, provider)?
    };
    let url = text(&row, "baseUrl");
    let key_text = std::str::from_utf8(&key.0).map_err(|_| not_configured(provider))?;
    let json = json_wanted(flags, context);
    let proxy = wefton_gateway::upstream::proxy_of(url);
    if !json {
        if let Some(proxy) = &proxy {
            writeln!(
                out,
                "the way out is the proxy {proxy} from the environment / 經由環境變數設定的代理伺服器 {proxy}"
            )
            .map_err(io_failure)?;
        }
        writeln!(
            out,
            "sending up to three requests to {url}, including up to two 17 KB cache probes. The provider charges for them. Your turn and daily token limits apply. / 將向 {url} 送出最多三個請求，含最多兩次各 17 KB 的快取測試。供應商會收費，適用每回合及每日 token 上限。"
        )
        .and_then(|()| out.flush())
        .map_err(io_failure)?;
    }
    crate::app_entry::n01_status::settle_dead_attempts(&store)?;
    let entry = Entry {
        provider,
        model: text(&row, "model"),
        base_url: url,
        key: key_text,
    };
    let check = CheckBudget::new(&context.data_dir, &entry);
    let budget = &check.budget;
    let mut asked = ask_provider(consent, &entry, budget, &["hi"])?;
    if let Some((status, body)) = asked
        .iter()
        .find(|(status, _)| !(200..300).contains(status))
    {
        // The failure itself carries only the relay's sentence, never the
        // provider's words. The person who asked gets those on the terminal:
        // one direct request, in human output only (machine output stays
        // parseable and log-safe).
        if !json {
            let api = provider_row(&row.id)?.map_or_else(|| "openai".to_owned(), |known| known.api);
            if let Some(shown) = provider_own_words(consent, &entry, &api, budget) {
                writeln!(out, "the provider said / 供應商說：{shown}").map_err(io_failure)?;
            }
        }
        let reason = provider_words(body, key_text);
        return Err(fail(
            ErrorCode::Forbidden,
            "api_route_check_failed",
            &format!("the check failed with status {status}: {reason}"),
            &format!("檢查失敗，狀態 {status}：{reason}"),
        ));
    }
    // The gateway also accepts streaming frames. This check asked for
    // one complete chat message, so an empty choice cannot confirm it.
    if !asked.first().is_some_and(|(_, body)| {
        serde_json::from_str::<Value>(body).is_ok_and(|reply| {
            let message = &reply["choices"][0]["message"];
            message["content"].is_string() || message["tool_calls"].is_array()
        })
    }) {
        return Err(fail(
            ErrorCode::IoError,
            "api_route_check_incomplete",
            "the provider returned no complete chat message",
            "供應商未傳回完整的對話訊息",
        ));
    }
    let named = |asked: &[(u16, String)]| {
        // Anthropic names cache reads in the original response. Translation
        // to chat can drop that field, but the budget saw it before translation.
        if budget.totals().cache_read.is_some() {
            return Some(true);
        }
        asked
            .iter()
            .filter(|(status, _)| (200..300).contains(status))
            .filter_map(|(_, body)| names_cached_input(body))
            .fold(None, |seen: Option<bool>, named| {
                Some(seen.unwrap_or(false) || named)
            })
    };
    // A small answer need not name what was cached. The same long text twice
    // is cached by every provider that caches at all.
    let mut reports = named(&asked);
    if reports == Some(false) {
        let long = "wefton checks whether this provider reports cached input. ".repeat(300);
        let twice = ask_provider(consent, &entry, budget, &[&long, &long])?;
        // Only two answers with a usage can say no: one that failed says nothing.
        reports = named(&twice).filter(|yes| {
            *yes || twice
                .iter()
                .all(|one| named(std::slice::from_ref(one)).is_some())
        });
        asked.extend(twice);
    }
    if let Some(reports) = reports {
        api_route::learn_cache(&store, provider, text(&row, "model"), reports)?;
    }
    let route = api_route::load(&store, provider)?;
    let limit = route.as_ref().map_or(Limit::Off, |route| route.turn);
    let shown = json!({
        "provider": provider,
        "ok": true,
        "requests": asked.len(),
        "proxy": proxy,
        "reportsCachedInput": reports,
        "turnLimit": limit_json(limit),
    });
    let mut line = format!("check ok / 檢查通過: provider={provider}");
    if reports == Some(false)
        && let Some((en, zh)) =
            route.and_then(|route| api_route::no_cache_text(&route, provider, text(&row, "model")))
    {
        line.push_str(&format!("\n{en} / {zh}"));
    }
    answer(flags, context, out, &shown, &line)
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    type Action = fn(&Flags, &GlobalContext, &mut dyn Write) -> Result<(), WeftonError>;
    let (declared, action): (_, Action) = match argv.get(1).map(String::as_str) {
        Some("set") => (API_ROUTE_SET, set),
        Some("list") => (API_ROUTE_LIST, list),
        Some("check") => (API_ROUTE_CHECK, check),
        Some("remove") => (API_ROUTE_REMOVE, remove),
        Some("route-add") => (API_ROUTE_ROUTE_ADD, route_add),
        Some("route-remove") => (API_ROUTE_ROUTE_REMOVE, route_remove),
        Some("route-order") => (API_ROUTE_ROUTE_ORDER, route_order),
        Some("route-limits") => (API_ROUTE_ROUTE_LIMITS, route_limits),
        _ => return Err(usage()),
    };
    // A key typed as an argument is refused without being repeated.
    let flags = Flags::parse_declared(&argv[2..], declared).map_err(|_| usage())?;
    if !flags.words.is_empty() {
        return Err(usage());
    }
    if let Some(project) = flags.value("project")
        && argv[1] != "check"
    {
        if argv[1] != "route-limits"
            || flags.value("turn-tokens").is_some()
            || flags.value("day-tokens").is_some()
        {
            require_person(&flags, context)?;
        }
        if store(context)?.get("projects", project)?.is_none() {
            return Err(fail(
                ErrorCode::NotFound,
                "project_not_found",
                "Unknown project. Run wefton status to check the project id. Route changes apply to the entire data directory.",
                "找不到專案。請用 wefton status 確認專案 ID。路由變更適用於整個資料目錄。",
            ));
        }
    }
    action(&flags, context, out)?;
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod tests {
    #[test]
    fn quote_route_in_recovery_command() {
        let error = super::route_not_configured("a;b");
        assert!(error.message.contains("--route 'a;b'"), "{}", error.message);
    }

    use super::*;
    use wefton_feature_ports::models::{
        CatalogEntry, CostPolicy, ModelService, ModelSyncSummary, RoutePolicy, SpawnCatalogEntry,
        SpawnModelPolicy, SyncRequest,
    };

    struct Inner {
        policy: SpawnModelPolicy,
    }

    impl ModelService for Inner {
        fn catalog(&self) -> Result<Vec<CatalogEntry>, WeftonError> {
            Ok(Vec::new())
        }
        fn spawn_model_policy(&self) -> Result<SpawnModelPolicy, WeftonError> {
            Ok(self.policy.clone())
        }
        fn provider_identity(&self, _provider_id: &str) -> Result<CatalogEntry, WeftonError> {
            Err(fail(
                ErrorCode::NotFound,
                "provider_unknown",
                "unknown provider",
                "未知的供應商",
            ))
        }
        fn route(&self, _model_id: &str) -> Result<RoutePolicy, WeftonError> {
            Err(fail(
                ErrorCode::NotFound,
                "route_unknown",
                "unknown route",
                "未知的路由",
            ))
        }
        fn cost_policy(&self) -> Result<CostPolicy, WeftonError> {
            Ok(CostPolicy)
        }
        fn sync(&self, _request: &SyncRequest) -> Result<ModelSyncSummary, WeftonError> {
            Err(fail(
                ErrorCode::Unsupported,
                "sync_unsupported",
                "sync is unsupported",
                "不支援同步",
            ))
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            Ok(JsonValue::Null)
        }
    }

    fn plant(data: &std::path::Path, id: &str) {
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        })
        .insert(
            ROUTES,
            &InsertRecord {
                id: id.into(),
                fields: [
                    (
                        "baseUrl".to_string(),
                        JsonValue::String("http://127.0.0.1:1/v1/".into()),
                    ),
                    ("model".to_string(), JsonValue::String("m".into())),
                ]
                .into(),
            },
        )
        .unwrap();
    }

    fn codex_row() -> SpawnCatalogEntry {
        SpawnCatalogEntry {
            model: "gpt 6".into(),
            runtime: "codex".into(),
            cli_id: None,
            efforts: vec!["high".into()],
            tier: None,
        }
    }

    #[test]
    fn route_rows_list_the_stored_routes_sorted() {
        let data = tempfile::tempdir().unwrap();
        assert!(pi_route_rows(data.path()).is_empty());
        plant(data.path(), "globex");
        plant(data.path(), "acme");
        let rows = pi_route_rows(data.path());
        assert_eq!(
            rows.iter()
                .map(|row| row.model.as_str())
                .collect::<Vec<_>>(),
            vec!["acme", "all-keys", "globex"]
        );
        assert!(rows.iter().all(|row| row.runtime == "pi"));
        assert!(rows.iter().all(|row| row.efforts.is_empty()));
        // No keyring, no network: rows come from the store alone.
    }

    #[test]
    fn route_rows_of_an_unreadable_store_are_empty() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("a-file-not-a-dir");
        std::fs::write(&file, b"fixture").unwrap();
        assert!(pi_route_rows(&file).is_empty());
    }

    #[test]
    fn route_row_of_a_removed_provider_is_not_a_sign_in() {
        let data = tempfile::tempdir().unwrap();
        plant(data.path(), "acme");
        let store = || {
            open_file_store(FileStoreOptions {
                dir: data.path().to_path_buf(),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            })
        };
        store()
            .insert(
                ROUTE_LISTS,
                &InsertRecord {
                    id: "team".into(),
                    fields: [(
                        "entries".to_string(),
                        JsonValue::Array(vec![JsonValue::Object(
                            [
                                ("provider".to_string(), JsonValue::String("acme".into())),
                                ("model".to_string(), JsonValue::String("m".into())),
                            ]
                            .into(),
                        )]),
                    )]
                    .into(),
                },
            )
            .unwrap();
        let names = |rows: Vec<SpawnCatalogEntry>| {
            rows.iter().map(|row| row.model.clone()).collect::<Vec<_>>()
        };
        assert!(names(pi_route_rows(data.path())).contains(&"team".to_string()));
        // Removing the provider leaves the named list behind, but the
        // stale list is not a sign-in and cannot run.
        store().delete(ROUTES, "acme", None).unwrap();
        assert!(pi_route_rows(data.path()).is_empty());
        assert!(
            store().get(ROUTE_LISTS, "team").unwrap().is_some(),
            "the stale list survives, filtered only"
        );
    }

    #[test]
    fn wrapped_policy_carries_the_inner_rows_and_the_routes() {
        let data = tempfile::tempdir().unwrap();
        plant(data.path(), "acme");
        let inner = Inner {
            policy: SpawnModelPolicy {
                catalog: vec![codex_row()],
                assignments: Default::default(),
            },
        };
        let policy = PiRouteModels::wrap(std::sync::Arc::new(inner), data.path().to_path_buf())
            .spawn_model_policy()
            .unwrap();
        assert_eq!(policy.catalog.len(), 2);
        assert_eq!(policy.catalog[0].model, "gpt 6");
        assert_eq!(policy.catalog[1].runtime, "pi");
        assert_eq!(policy.catalog[1].model, "acme");
    }

    #[test]
    fn wrapped_policy_without_routes_is_unchanged() {
        let data = tempfile::tempdir().unwrap();
        let inner = Inner {
            policy: SpawnModelPolicy {
                catalog: vec![codex_row()],
                assignments: Default::default(),
            },
        };
        let policy = PiRouteModels::wrap(std::sync::Arc::new(inner), data.path().to_path_buf())
            .spawn_model_policy()
            .unwrap();
        assert_eq!(policy.catalog.len(), 1);
        assert_eq!(policy.catalog[0].model, "gpt 6");
    }

    #[test]
    fn wrapped_policy_keeps_an_inner_pi_row() {
        let data = tempfile::tempdir().unwrap();
        plant(data.path(), "acme");
        let inner = Inner {
            policy: SpawnModelPolicy {
                catalog: vec![SpawnCatalogEntry {
                    model: "acme".into(),
                    // As sync writes it: the short cli, one name with
                    // the route rows, so the same name dedups.
                    runtime: "pi".into(),
                    cli_id: None,
                    efforts: Vec::new(),
                    tier: None,
                }],
                assignments: Default::default(),
            },
        };
        let policy = PiRouteModels::wrap(std::sync::Arc::new(inner), data.path().to_path_buf())
            .spawn_model_policy()
            .unwrap();
        assert_eq!(policy.catalog.len(), 1);
    }

    #[test]
    fn a_stored_route_leaves_a_listed_pi_model_startable() {
        use wefton_contracts::launch_answer::{CatalogRow, MachineFacts, StartAnswer, StartQuery};
        let data = tempfile::tempdir().unwrap();
        plant(data.path(), "acme");
        // A synced vendor row beside the route, as sync writes it.
        let inner = Inner {
            policy: SpawnModelPolicy {
                catalog: vec![SpawnCatalogEntry {
                    model: "pi-listed".into(),
                    runtime: "pi".into(),
                    cli_id: Some("pi-listed".into()),
                    efforts: Vec::new(),
                    tier: None,
                }],
                assignments: Default::default(),
            },
        };
        let policy = PiRouteModels::wrap(std::sync::Arc::new(inner), data.path().to_path_buf())
            .spawn_model_policy()
            .unwrap();
        // Route rows beside the listed row, one name for the look.
        assert!(
            policy.catalog.iter().any(|row| row.model == "pi-listed"),
            "{:?}",
            policy
                .catalog
                .iter()
                .map(|row| (&row.runtime, &row.model))
                .collect::<Vec<_>>()
        );
        assert!(
            policy.catalog.iter().any(|row| row.model == "acme"),
            "{:?}",
            policy
                .catalog
                .iter()
                .map(|row| (&row.runtime, &row.model))
                .collect::<Vec<_>>()
        );
        assert!(
            policy.catalog.iter().all(|row| row.runtime == "pi"),
            "{:?}",
            policy
                .catalog
                .iter()
                .map(|row| (&row.runtime, &row.model))
                .collect::<Vec<_>>()
        );
        // The seat holds the listed model: the one answer launches it,
        // the stored route beside it notwithstanding.
        let rows: Vec<CatalogRow> = policy
            .catalog
            .iter()
            .map(|row| CatalogRow {
                model: row.model.clone(),
                cli_id: row.cli_id.clone(),
                efforts: row.efforts.clone(),
                namespace: row.runtime.clone(),
            })
            .collect();
        // The namespace is the platform-neutral point; judge it where pi
        // launches.
        let os = "linux";
        let query = StartQuery {
            runtime: "pi.pi",
            role: "worker",
            os,
            model: Some("pi-listed"),
            effort: None,
            network: None,
            machine: MachineFacts::default(),
            catalog: &rows,
            acp: wefton_contracts::acp_live_facts::acp_input_for(
                os,
                "pi.pi",
                None,
                &rows,
                Some("pi-listed"),
            ),
            agent: Some("seat-1"),
        };
        assert!(
            matches!(
                wefton_contracts::launch_answer::answer(&query),
                StartAnswer::Launch(_)
            ),
            "a seat on the listed pi model starts with a route stored"
        );
    }

    #[test]
    fn an_address_is_https_or_this_machine() {
        for good in [
            "https://api.example.com/v1/",
            "http://127.0.0.1:1/v1/",
            "http://[::1]:1/v1/",
            "http://localhost/v1/",
        ] {
            assert_eq!(checked_base_url(good).unwrap(), good);
        }
        for bad in [
            "http://127.0.0.2/v1/",
            "http://example.com/v1/",
            "https://u:p@example.com/",
            "ftp://127.0.0.1/",
        ] {
            assert!(checked_base_url(bad).is_err(), "{bad}");
        }
    }

    /// One canned answer, recording the request head.
    fn word_stub(answer: impl Into<String>) -> (String, std::sync::Arc<std::sync::Mutex<String>>) {
        use std::io::{Read as _, Write as _};
        let answer = answer.into();
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1/", socket.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let recorded = seen.clone();
        std::thread::spawn(move || {
            let (mut stream, _) = socket.accept().unwrap();
            let mut head = vec![0u8; 4096];
            let mut read = Vec::new();
            loop {
                let count = stream.read(&mut head).unwrap();
                if count == 0 {
                    break;
                }
                read.extend_from_slice(&head[..count]);
                if read.windows(4).any(|part| part == b"\r\n\r\n") {
                    break;
                }
            }
            *recorded.lock().unwrap() = String::from_utf8_lossy(&read).into_owned();
            let reply = format!(
                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        });
        (base, seen)
    }

    fn probe_words(base_url: &str, api: &str, model: &str, key: &str) -> Option<String> {
        let data = tempfile::tempdir().unwrap();
        let entry = Entry {
            provider: "local",
            base_url,
            model,
            key,
        };
        let check = CheckBudget::new(data.path(), &entry);
        provider_own_words(
            crate::app_entry::host_probe::test_consent().unwrap(),
            &entry,
            api,
            &check.budget,
        )
    }

    #[test]
    fn check_shows_the_providers_own_words_from_one_direct_request() {
        let key = "made-up-direct-key-0123456789";
        // The key in plain words is masked; the provider's own marker stays
        // for the terminal, without control characters.
        let (base, seen) = word_stub(
            "{\"error\":{\"message\":\"zirconium overdrawn for made-up-direct-key-0123456789\\u001b[31m\"}}",
        );
        let shown = probe_words(&base, "openai", "m", key).unwrap();
        assert!(shown.contains("zirconium"), "{shown}");
        assert!(shown.contains("[key]"), "{shown}");
        assert!(!shown.contains(key), "{shown}");
        assert!(!shown.chars().any(|c| c.is_control()), "{shown}");
        let seen = seen.lock().unwrap().clone();
        assert!(seen.contains("POST /v1/chat/completions"), "{seen}");
        assert!(seen.contains(&format!("Bearer {key}")), "{seen}");
        // The key hidden in escapes is not shown at all.
        let tricky = "made-up\"quoted/key-99";
        let escaped = serde_json::to_string(&format!("bad key {tricky}")).unwrap();
        let (base, _) = word_stub(escaped);
        let shown = probe_words(&base, "openai", "m", tricky).unwrap();
        assert!(shown.contains("not shown"), "{shown}");
        // Anthropic providers are asked at their own path and version.
        let (base, seen) = word_stub("{\"type\":\"error\"}");
        let _ = probe_words(&base, "anthropic", "m", key).unwrap();
        let seen = seen.lock().unwrap().clone();
        assert!(seen.contains("POST /v1/messages"), "{seen}");
        assert!(seen.contains("anthropic-version"), "{seen}");
        assert!(seen.contains(&format!("x-api-key: {key}")), "{seen}");
        assert!(
            !seen.to_ascii_lowercase().contains("authorization:"),
            "{seen}"
        );
        let (base, seen) = word_stub("marker\u{202e}hidden\u{2028}next");
        let shown = probe_words(base.trim_end_matches('/'), "openai", "m", key).unwrap();
        assert!(!shown.contains(['\u{202e}', '\u{2028}']), "{shown}");
        assert!(seen.lock().unwrap().contains("POST /v1/chat/completions"));
        // Unreachable: no words, and the check's own failure says that.
        assert!(probe_words("http://127.0.0.1:1/v1/", "openai", "m", key).is_none());
    }

    #[test]
    fn check_provider_words_hides_every_transformed_key() {
        let key = "fixture-\"key/+0123456789";
        for form in wefton_gateway::routes::key_forms(key) {
            let (base, _) = word_stub(format!("provider said {form}"));
            let shown = probe_words(&base, "openai", "m", key).unwrap();
            assert!(!shown.contains(&form), "provider returned a key form");
        }
    }

    #[test]
    fn a_key_in_json_escapes_is_not_shown() {
        let key = "made-up\"quoted/key-0123456789";
        let once = serde_json::to_string(&format!("bad key {key}")).unwrap();
        let twice = serde_json::to_string(&once).unwrap();
        let slashed = once.replace('/', "\\/");
        let unicode = once.replace('m', "\\u006d");
        for body in [key.to_owned(), once, twice, slashed, unicode] {
            let shown = provider_words(&body, key);
            let mut plain = shown.clone();
            for _ in 0..4 {
                assert!(!plain.contains(key), "{shown}");
                plain = unescaped(&plain);
            }
        }
        assert_eq!(provider_words("quota used up", key), "quota used up");
    }

    #[test]
    fn a_bound_agent_never_passes_whatever_the_actor_flag_says() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let data = tempfile::tempdir().unwrap();
        // lead-1 holds a live lease: only the binding may refuse below.
        let store = open_file_store(FileStoreOptions {
            dir: data.path().join("projects").join("p1"),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: "lead-1".into(),
                    fields: [
                        ("role".into(), JsonValue::String("leader".into())),
                        ("status".into(), JsonValue::String("ACTIVE".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        store
            .insert(
                "leases",
                &InsertRecord {
                    id: "p1".into(),
                    fields: [
                        ("leaderId".into(), JsonValue::String("lead-1".into())),
                        (
                            "expiresAt".into(),
                            JsonValue::String("2999-01-01T00:00:00.000Z".into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let context = GlobalContext {
            data_dir: data.path().to_path_buf(),
            data_source: "test".to_string(),
            actor: Some("agent:lead-1".to_string()),
            project: Some("p1".to_string()),
            json_output: false,
            platform: "linux".to_string(),
        };
        for flag in ["human:spoof", "agent:lead-1"] {
            let flags =
                Flags::parse(&["--actor".to_string(), flag.to_string()], &["actor"], &[]).unwrap();
            assert!(
                require_person(&flags, &context).is_err(),
                "bound as agent:lead-1, flag {flag} must not pass"
            );
        }
    }

    #[test]
    fn entry_waits_for_both_provider_and_model_holds() {
        let data = tempfile::tempdir().unwrap();
        plant(data.path(), "p0");
        let store = open_file_store(FileStoreOptions {
            dir: data.path().to_owned(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let waiting = |model: &str, delay: u64, reason: &str| {
            JsonValue::Object(
                [
                    ("provider".into(), JsonValue::String("p0".into())),
                    ("model".into(), JsonValue::String(model.into())),
                    ("state".into(), JsonValue::String("waiting".into())),
                    (
                        "until".into(),
                        JsonValue::Number(JsonNumber::Unsigned(now + delay)),
                    ),
                    ("reason".into(), JsonValue::String(reason.into())),
                ]
                .into(),
            )
        };
        let notes = vec![
            waiting("", 600, "circuit open"),
            waiting("m", 1200, "rate-limited"),
            waiting("sibling", 300, "rate-limited"),
        ];
        store
            .insert(
                "api-route-health",
                &InsertRecord {
                    id: "mix".into(),
                    fields: [("entries".into(), JsonValue::Array(notes))].into(),
                },
            )
            .unwrap();
        let model = entry_health_with(&store, "mix", "p0", "m", true);
        assert_eq!(model.until, Some(now + 1200));
        assert_eq!(model.reason, "rate-limited");
        let sibling = entry_health_with(&store, "mix", "p0", "sibling", true);
        assert_eq!(sibling.until, Some(now + 600));
        assert_eq!(sibling.reason, "circuit open");
    }

    #[test]
    fn a_persisted_off_note_shows_with_its_reason() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let data = tempfile::tempdir().unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: data.path().to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
        store
            .insert(
                ROUTES,
                &InsertRecord {
                    id: "groq".into(),
                    fields: [
                        (
                            "baseUrl".into(),
                            JsonValue::String("https://api.groq.com/openai/v1/".into()),
                        ),
                        ("model".into(), JsonValue::String("m".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let note = |state: &str, reason: &str| {
            JsonValue::Object(
                [
                    ("provider".to_string(), JsonValue::String("groq".into())),
                    ("model".to_string(), JsonValue::String(String::new())),
                    ("state".to_string(), JsonValue::String(state.into())),
                    ("reason".to_string(), JsonValue::String(reason.into())),
                ]
                .into(),
            )
        };
        store
            .insert(
                "api-route-health",
                &InsertRecord {
                    id: "mix".into(),
                    fields: [(
                        "entries".to_string(),
                        JsonValue::Array(vec![note("off", "spent for today")]),
                    )]
                    .into(),
                },
            )
            .unwrap();
        // The keyring holds the key: only the note may switch the entry off.
        let seen = entry_health_with(&store, "mix", "groq", "m", true);
        assert_eq!(seen.state, "off");
        assert_eq!(seen.reason, "spent for today");
        // Without the key the static answer stands, note or none.
        let seen = entry_health_with(&store, "mix", "groq", "m", false);
        assert_eq!(seen.state, "off");
        assert_eq!(seen.reason, "no key stored");
    }
}
