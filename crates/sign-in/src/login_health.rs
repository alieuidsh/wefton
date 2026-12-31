use std::time::{Duration, SystemTime};
use wefton_contracts::runtime_list::aliases::canonical_runtime_id;
use wefton_execution_ports::{
    clock::ClockPort,
    process::{ProcessPort, ProcessSpawnRequest},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    Ok,
    NotLoggedIn,
    Revoked,
    RefreshReused,
    Unknown(String),
}

impl ProbeOutcome {
    pub fn class(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NotLoggedIn => "not_logged_in",
            Self::Revoked => "revoked",
            Self::RefreshReused => "refresh_reused",
            Self::Unknown(_) => "unknown",
        }
    }
}

pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

pub trait LoginProbe {
    fn probe(&self, runtime_id: &str) -> ProbeOutcome;
}

pub fn classify_probe_output(runtime_id: &str, exit_status: i32, output: &str) -> ProbeOutcome {
    // ACP runtimes are never reported logged-in from a CLI
    // exit code alone; only an explicit not-logged-in signal is honoured.
    let acp_cli = matches!(runtime_id, "github.copilot" | "google.agy");
    let runtime_id = runtime_id.rsplit('.').next().unwrap_or(runtime_id);
    let lower = output.to_ascii_lowercase();
    if runtime_id == "codex" {
        // The JSON-RPC answer decides first: a "401" in an account
        // e-mail address or a path means nothing. Bare words only
        // classify output that carries no answer at all.
        for line in output.lines() {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if value.get("id").and_then(serde_json::Value::as_i64) != Some(2) {
                continue;
            }
            if let Some(account) = value.pointer("/result/account") {
                return if account.is_null() {
                    ProbeOutcome::NotLoggedIn
                } else if account.is_object() {
                    ProbeOutcome::Ok
                } else {
                    ProbeOutcome::Unknown("invalid account".into())
                };
            }
            if let Some(error) = value.get("error") {
                let message = error
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if message.contains("refresh_token_reused")
                    || message.contains("account credentials changed during refresh")
                {
                    return ProbeOutcome::RefreshReused;
                }
                match error.get("code").and_then(serde_json::Value::as_i64) {
                    Some(-32000) => return ProbeOutcome::NotLoggedIn,
                    Some(401) => return ProbeOutcome::Revoked,
                    Some(code) => return ProbeOutcome::Unknown(format!("account error {code}")),
                    None => continue,
                }
            }
        }
        if lower.contains("refresh_token_reused")
            || lower.contains("account credentials changed during refresh")
        {
            return ProbeOutcome::RefreshReused;
        }
        if lower.contains("authentication required") || lower.contains("-32000") {
            return ProbeOutcome::NotLoggedIn;
        }
        if lower.contains("401") {
            return ProbeOutcome::Revoked;
        }
    }
    if acp_cli && (lower.contains("not logged in") || lower.contains("login required")) {
        return ProbeOutcome::NotLoggedIn;
    }
    if acp_cli {
        return ProbeOutcome::Unknown("unrecognized response".into());
    }
    if runtime_id == "muse" && lower.contains("not logged in") {
        return ProbeOutcome::NotLoggedIn;
    }
    if runtime_id == "muse"
        && exit_status == 0
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(output)
        && value
            .get("authenticated")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    {
        return ProbeOutcome::Ok;
    }
    // `grok usage --json` without a sign-in prints
    // "Error: Not signed in ..." (not JSON) and names `grok login`.
    if runtime_id == "grok" && lower.contains("not signed in") {
        return ProbeOutcome::NotLoggedIn;
    }
    if runtime_id == "grok"
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(output)
        && let Some(status) = value.get("status").and_then(serde_json::Value::as_str)
    {
        if matches!(status, "ok" | "active") && exit_status == 0 {
            return ProbeOutcome::Ok;
        }
        return ProbeOutcome::Unknown(status.to_owned());
    }
    ProbeOutcome::Unknown("unrecognized response".to_owned())
}

pub struct CliProbe {
    pub codex: std::path::PathBuf,
    pub muse: std::path::PathBuf,
    pub grok: std::path::PathBuf,
    pub timeout: Duration,
}

/// Presence facts for manifest login checks (no contents, no secrets).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoginPresence {
    pub file_exists: Option<bool>,
    pub env_present: Option<bool>,
    pub last_open_auth_ok: Option<bool>,
}

impl LoginPresence {
    pub fn outcome(self, id: &str) -> ProbeOutcome {
        use wefton_contracts::acp_manifest_facts::{acp_login_check_kind, acp_login_hint};
        self.for_check(
            acp_login_check_kind(id),
            &acp_login_hint(id).unwrap_or_default(),
        )
    }
    pub fn for_check(self, kind: &str, hint: &str) -> ProbeOutcome {
        match wefton_contracts::acp_manifest_facts::acp_login_outcome(
            kind,
            self.file_exists,
            self.env_present,
            self.last_open_auth_ok,
        ) {
            "logged_in" => ProbeOutcome::Ok,
            "not_logged_in" => ProbeOutcome::NotLoggedIn,
            _ => ProbeOutcome::Unknown(format!(
                "unknown before first ACP open / 首次開啟前未知 {}",
                hint
            )),
        }
    }
}
pub struct PortCliProbe<'a> {
    pub cli: &'a CliProbe,
    pub process: &'a dyn ProcessPort,
    pub clock: &'a dyn ClockPort,
    pub request: ProcessSpawnRequest,
    pub presence: LoginPresence,
}

impl LoginProbe for PortCliProbe<'_> {
    fn probe(&self, runtime_id: &str) -> ProbeOutcome {
        let canonical_owned = wefton_contracts::acp_manifest_facts::acp_canonical_id(runtime_id)
            .unwrap_or_else(|| canonical_runtime_id(runtime_id));
        let canonical = canonical_owned.as_str();
        // Copilot/agy login health never launches the vendor CLI.
        // Exact ids and declared legacy aliases resolve here; suffix ids
        // such as `unverified.copilot` never match and never spawn.
        if matches!(canonical, "github.copilot" | "google.agy") {
            return self.presence.outcome(canonical);
        }
        // Native probes match the full canonical id only (no suffix match).
        let runtime_id = match canonical {
            "openai.codex" | "codex" => "codex",
            "meta.muse" | "muse" => "muse",
            "xai.grok" | "grok" => "grok",
            _ => return ProbeOutcome::Unknown("unknown runtime".into()),
        };
        let path = match runtime_id {
            "codex" => &self.cli.codex,
            "muse" => &self.cli.muse,
            "grok" => &self.cli.grok,
            _ => return ProbeOutcome::Unknown("unknown runtime".into()),
        };
        let Some(command) = path.to_str().map(str::to_owned) else {
            return ProbeOutcome::Unknown("invalid executable".into());
        };
        let (args, input): (Vec<String>, &[u8]) = match runtime_id {
            "codex" => (vec!["app-server".into()], b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"wefton\",\"version\":\"1\"}}}\n{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"account/read\",\"params\":{\"refreshToken\":false}}\n"),
            "muse" | "grok" => (vec!["usage".into(), "--json".into()], b""),
            _ => return ProbeOutcome::Unknown("unknown runtime".into()),
        };
        let mut request = self.request.clone();
        request.command = command;
        request.argv = args;
        request.deadline.remaining_ms =
            u64::try_from(self.cli.timeout.as_millis()).unwrap_or(u64::MAX);
        request.deadline.absolute_not_after_utc = None;
        let outcome = match wefton_execution_ports::bounded_run::run_port_bounded_input(
            self.process,
            &request,
            input.to_vec(),
        ) {
            wefton_execution_ports::bounded_run::PortResult::Completed(outcome) => outcome,
            wefton_execution_ports::bounded_run::PortResult::Refused(_) => {
                return ProbeOutcome::Unknown("spawn failed".into());
            }
            wefton_execution_ports::bounded_run::PortResult::Uncertain { .. } => {
                return ProbeOutcome::Unknown("spawn unconfirmed".into());
            }
        };
        if outcome.cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
            return ProbeOutcome::Unknown("cleanup unconfirmed".into());
        }
        if outcome.wait_failed
            || outcome.timed_out
            || outcome.output_error
            || outcome.stdout_truncated
        {
            return ProbeOutcome::Unknown("timeout".into());
        }
        let exit_code = outcome.exit_code.unwrap_or(-1);
        let mut bytes = outcome.stdout;
        bytes.push(b'\n');
        bytes.extend(outcome.stderr);
        classify_probe_output(canonical, exit_code, &String::from_utf8_lossy(&bytes))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthReading {
    pub at: SystemTime,
    pub outcome: ProbeOutcome,
}

pub trait HealthStore {
    fn get(&self, runtime: &str) -> Option<HealthReading>;
    fn put(&mut self, runtime: &str, reading: HealthReading);
}

pub trait HealthNotifier {
    fn notify(&mut self, runtime: &str, class: &str);
}

#[allow(clippy::too_many_arguments)]
/// The human login hint declared by a runtime's ACP manifest
/// (`login.hint`), for not-logged-in guidance. `None` when the runtime
/// has no ACP manifest.
pub fn acp_login_hint(runtime_id: &str) -> Option<String> {
    wefton_contracts::acp_manifest_facts::acp_login_hint(runtime_id)
}

pub fn check_health(
    probe: &dyn LoginProbe,
    store: &mut dyn HealthStore,
    notifier: &mut dyn HealthNotifier,
    runtime: &str,
    clock: &dyn ClockPort,
    interval: Duration,
    force: bool,
) -> Option<HealthReading> {
    let now = clock.now();
    let previous = store.get(runtime);
    if !force
        && previous.as_ref().is_some_and(|reading| {
            now.duration_since(reading.at)
                .map_or(true, |elapsed| elapsed < interval)
        })
    {
        return None;
    }
    let outcome = probe.probe(runtime);
    if previous
        .as_ref()
        .is_some_and(|reading| reading.outcome == ProbeOutcome::Ok)
        && outcome != ProbeOutcome::Ok
    {
        notifier.notify(runtime, outcome.class());
    }
    let reading = HealthReading { at: now, outcome };
    store.put(runtime, reading.clone());
    Some(reading)
}
