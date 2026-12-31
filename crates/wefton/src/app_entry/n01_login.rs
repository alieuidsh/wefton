use std::sync::Arc;

pub struct LoginOwners {
    pub signin: wefton_sign_in::signin_login::SigninCoordinator,
    pub inventory: wefton_setup::startup_choice::SetupInventory,
}

impl LoginOwners {
    pub fn verify_login_file(
        &self,
        runtime_id: &str,
        volume: &std::path::Path,
        credential_name: &str,
        not_before: std::time::SystemTime,
        now: std::time::SystemTime,
    ) -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        self.signin
            .verify_login_file(runtime_id, volume, credential_name, not_before, now)
    }
}

pub fn login_owners(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    isolation: Arc<dyn wefton_feature_ports::isolation::IsolationService>,
    recording: Arc<dyn wefton_sign_in::signin_record::SigninRecordingPort>,
    inputs: wefton_sign_in::signin_login::SigninInputs,
) -> LoginOwners {
    LoginOwners {
        signin: wefton_sign_in::signin_login::signin_coordinator(
            state.state.clone(),
            execution.backend.clone(),
            isolation,
            recording,
            inputs,
        ),
        inventory: wefton_setup::startup_choice::setup_inventory(
            state.state.clone(),
            execution.registration.clone(),
        ),
    }
}

use super::sign_in_check::{SignIn, Unchecked};

/// How a refused start names an expired sign-in.
const SIGN_IN_EXPIRED: &str = "Sign-in expired";

/// How long a kept answer holds while nothing it rests on changed.
const KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// "Not signed in" is asked again sooner, for a person who has just signed in.
const KEPT_SIGNED_OUT: std::time::Duration = std::time::Duration::from_secs(30);

/// One answer and what it rests on.
#[derive(Clone)]
struct Kept {
    basis: String,
    /// By the clock that runs on while the computer sleeps.
    asked: std::time::Duration,
    outcome: wefton_sign_in::login_health::ProbeOutcome,
}

/// The answers of this program, one place for everybody who asks: the round
/// that looks for held messages and the assignment of reviews learn of a
/// signed-out vendor together.
#[derive(Default)]
struct KeptAnswers {
    /// By data folder, runtime and account.
    answers: std::collections::BTreeMap<(std::path::PathBuf, String, Option<String>), Kept>,
    /// The starts that failed for the sign-in, as last seen: by data folder,
    /// project and runtime.
    refusals: std::collections::BTreeMap<(std::path::PathBuf, String), RefusedStarts>,
    /// Counts the drops: an answer asked before one is not kept after it.
    drops: u64,
}

type RefusedStarts = std::collections::BTreeMap<String, String>;

fn kept_answers() -> std::sync::MutexGuard<'static, KeptAnswers> {
    static KEPT: std::sync::LazyLock<std::sync::Mutex<KeptAnswers>> =
        std::sync::LazyLock::new(Default::default);
    KEPT.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One row for each runtime: a start was refused because its sign-in had
/// expired. A start runs in a program of its own; its row is how the resident
/// runner and every other program hear of it.
const REFUSED: &str = "sign-in-refused";

impl Kept {
    fn holds(&self, basis: &str, age: std::time::Duration) -> bool {
        use wefton_sign_in::login_health::ProbeOutcome;
        let limit = match self.outcome {
            ProbeOutcome::Ok | ProbeOutcome::Unknown(_) => KEPT_FOR,
            _ => KEPT_SIGNED_OUT,
        };
        self.basis == basis && age < limit
    }
}

/// What tells one state of a file from the next, without opening it.
fn file_mark(path: &std::path::Path) -> String {
    let Ok(meta) = std::fs::metadata(path) else {
        return "none".into();
    };
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
    };
    #[cfg(not(unix))]
    let identity = ();
    format!("{} {:?} {identity:?}", meta.len(), meta.modified().ok())
}

/// Read a runtime's login using a bounded, read-only isolated probe.
#[derive(Clone)]
pub(crate) struct RuntimeLoginHealth {
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    #[cfg(target_os = "linux")]
    process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    data_dir: std::path::PathBuf,
    /// The sleep-inclusive clock answers are aged by: the boot clock in
    /// production, fixed values under test (a test must not depend on how
    /// long ago its host was switched on).
    boot_now: Arc<dyn Fn() -> std::time::Duration + Send + Sync>,
}

impl RuntimeLoginHealth {
    pub(crate) fn new(
        state: Arc<dyn wefton_state_ports::store::StatePorts>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
        clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
        data_dir: std::path::PathBuf,
    ) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = process;
        Self {
            state,
            #[cfg(target_os = "linux")]
            process,
            clock,
            data_dir,
            boot_now: Arc::new(wefton_process::clock::since_boot),
        }
    }

    #[cfg(test)]
    fn with_boot_now(
        mut self,
        boot_now: Arc<dyn Fn() -> std::time::Duration + Send + Sync>,
    ) -> Self {
        self.boot_now = boot_now;
        self
    }

    /// The answer of [`Self::check`], asked again only when something it
    /// rests on changed or it is too old. The check starts the vendor's
    /// program, so nobody may start it just to look.
    fn check_kept(
        &self,
        runtime: &str,
        account: Option<&str>,
    ) -> wefton_sign_in::login_health::ProbeOutcome {
        let basis = self.basis(runtime, account);
        let key = (
            self.data_dir.clone(),
            runtime.to_owned(),
            account.map(str::to_owned),
        );
        let now = (self.boot_now)();
        if let Some(held) = kept_answers().answers.get(&key)
            && held.holds(&basis, now.saturating_sub(held.asked))
        {
            return held.outcome.clone();
        }
        // Asked without the lock: the vendor's program may take seconds.
        let drops = kept_answers().drops;
        let outcome = self.check(runtime, account);
        let answer = Kept {
            basis,
            asked: now,
            outcome: outcome.clone(),
        };
        let mut kept = kept_answers();
        if kept.drops == drops {
            kept.answers.insert(key, answer);
        }
        outcome
    }

    /// Note that a start was refused for an expired sign-in: every answer kept
    /// for this runtime rests on this row and is asked anew.
    fn note_refused(&self, runtime: &str) {
        use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
        use wefton_state_ports::store::InsertRecord;
        let store = self.state.store();
        let at = self
            .clock
            .now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| u64::try_from(time.as_millis()).unwrap_or(0));
        let at = || JsonValue::Number(JsonNumber::Unsigned(at));
        let row = InsertRecord {
            id: runtime.into(),
            fields: [("at_ms".to_owned(), at())].into(),
        };
        let noted = match store.insert(REFUSED, &row) {
            Err(error) if error.code == ErrorCode::Conflict => store
                .update(REFUSED, runtime, None, &mut |row| {
                    row.fields.insert("at_ms".into(), at());
                    Ok(Some(row.clone()))
                })
                .map(|_| ()),
            other => other.map(|_| ()),
        };
        if let Err(error) = noted {
            wefton_foundation::eprintln_clean!("sign_in_refusal_not_noted: {}", error.message);
        }
    }

    /// The program, the sign-in file and the last refused start as they are now,
    /// by their marks.
    fn basis(&self, runtime: &str, account: Option<&str>) -> String {
        let program =
            wefton_plugins::registry::n01_registry_file::inventory(self.state.filesystem())
                .ok()
                .and_then(|entries| entries.into_iter().find(|entry| entry.id == runtime))
                .and_then(|entry| entry.path)
                .map(|path| format!("{path} {}", file_mark(std::path::Path::new(&path))));
        let file = self
            .sign_in_file(runtime, account)
            .map(|path| format!("{} {}", path.display(), file_mark(&path)))
            .ok();
        let refused = self
            .state
            .store()
            .get(REFUSED, runtime)
            .ok()
            .flatten()
            .map(|row| row.version);
        format!("{program:?}|{file:?}|{refused:?}")
    }

    /// Where the sign-in of this runtime and account lies.
    fn sign_in_file(
        &self,
        runtime: &str,
        account: Option<&str>,
    ) -> Result<std::path::PathBuf, Unchecked> {
        use Unchecked::SignInFileUnavailable;
        #[cfg(target_os = "linux")]
        if account.is_none()
            && let Some(path) = wefton_execution_ports::person_login::wefton_login_primary_file(
                runtime,
                &self.data_dir,
            )
        {
            return Ok(path);
        }
        let home = match account {
            Some(path) => {
                wefton_execution_ports::account_login::resolve_account_login_dir(&Some(path.into()))
                    .map_err(|_| SignInFileUnavailable)?
                    .ok_or(SignInFileUnavailable)?
            }
            None => std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .ok_or(SignInFileUnavailable)?,
        };
        #[cfg(target_os = "linux")]
        {
            let _ = home;
            Err(SignInFileUnavailable)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let relative = match runtime {
                "openai.codex" => ".codex/auth.json",
                "meta.muse" => ".config/muse/auth.json",
                "xai.grok" => ".grok/auth.json",
                _ => return Err(SignInFileUnavailable),
            };
            Ok(home.join(relative))
        }
    }

    /// Drop the answers of every runtime whose turns in this project failed for
    /// the sign-in since the last look, whichever agent it was and whether or
    /// not a message still waits for it. A row that went away counts as well:
    /// it was there and nobody looked.
    fn drop_doubtful(&self, project: &str, store: &dyn wefton_state_ports::store::StorePort) {
        use wefton_foundation::core_error::JsonValue;
        use wefton_sign_in::login_health::{ProbeOutcome, classify_probe_output};
        let mut seen = RefusedStarts::new();
        for (collection, words, count) in [
            ("runner-wake-pauses", "cause", "tries"),
            ("runner-wake-failures", "error", "count"),
        ] {
            for row in store.list(collection, &|_| true).unwrap_or_default() {
                let (Some(JsonValue::String(agent)), Some(JsonValue::String(why))) =
                    (row.fields.get("agent_id"), row.fields.get(words))
                else {
                    continue;
                };
                let runtime = store.get("agents", agent).ok().flatten();
                let Some(JsonValue::String(runtime)) = runtime
                    .as_ref()
                    .and_then(|agent| agent.fields.get("runtimePluginId"))
                else {
                    continue;
                };
                if why.contains(SIGN_IN_EXPIRED)
                    || !matches!(
                        classify_probe_output(runtime, 1, why),
                        ProbeOutcome::Ok | ProbeOutcome::Unknown(_)
                    )
                {
                    let mark = format!("{} {:?};", row.id, row.fields.get(count));
                    seen.entry(runtime.clone()).or_default().push_str(&mark);
                }
            }
        }
        let mut kept = kept_answers();
        let key = (self.data_dir.clone(), project.to_owned());
        let before = kept.refusals.insert(key, seen.clone()).unwrap_or_default();
        kept.drops += u64::from(before != seen);
        kept.answers.retain(|(folder, runtime, _), _| {
            *folder != self.data_dir || before.get(runtime) == seen.get(runtime)
        });
    }

    pub(crate) fn check(
        &self,
        runtime: &str,
        account: Option<&str>,
    ) -> wefton_sign_in::login_health::ProbeOutcome {
        use wefton_sign_in::login_health::{
            HealthNotifier, HealthReading, HealthStore, LoginProbe, ProbeOutcome, check_health,
        };
        struct Memory(Option<HealthReading>);
        impl HealthStore for Memory {
            fn get(&self, _: &str) -> Option<HealthReading> {
                self.0.clone()
            }
            fn put(&mut self, _: &str, reading: HealthReading) {
                self.0 = Some(reading);
            }
        }
        struct Notices;
        impl HealthNotifier for Notices {
            fn notify(&mut self, _: &str, _: &str) {}
        }
        struct Probe<'a> {
            health: &'a RuntimeLoginHealth,
            account: Option<&'a str>,
        }
        impl LoginProbe for Probe<'_> {
            fn probe(&self, runtime: &str) -> ProbeOutcome {
                self.health.probe(runtime, self.account)
            }
        }
        check_health(
            &Probe {
                health: self,
                account,
            },
            &mut Memory(None),
            &mut Notices,
            runtime,
            self.clock.as_ref(),
            std::time::Duration::ZERO,
            true,
        )
        .map(|reading| reading.outcome)
        .unwrap_or_else(|| ProbeOutcome::Unknown("unavailable".into()))
    }

    /// The sign-in answer of a runtime over every account set up for it.
    /// Runtimes without a program probe answer from their sign-in
    /// presence: absent means signed out (or never signed in), so a
    /// review never waits for them. The answer is recorded per change
    /// of state (below), so audit.log keeps one line for a refused or
    /// timed-out check.
    pub(crate) fn runtime_sign_in(&self, runtime: &str) -> Option<SignIn> {
        let answer = self.runtime_sign_in_answer(runtime);
        if let Some(answer) = &answer {
            self.record_sign_in_state(runtime, answer);
        }
        answer
    }

    fn runtime_sign_in_answer(&self, runtime: &str) -> Option<SignIn> {
        if !matches!(runtime, "openai.codex" | "meta.muse" | "xai.grok") {
            #[cfg(target_os = "linux")]
            {
                return Some(super::sign_in_check::presence_sign_in_at(
                    runtime,
                    std::env::home_dir().as_deref(),
                    Some(self.data_dir.as_path()),
                    &wefton_host_state::core_locations::person_vars_from_process(),
                ));
            }
            #[cfg(not(target_os = "linux"))]
            {
                return Some(super::sign_in_check::presence_sign_in_at(
                    runtime,
                    None,
                    None,
                    &wefton_execution_ports::person_login::PersonVars::none(),
                ));
            }
        }
        let accounts = wefton_usage::vendor_accounts::ordered(self.state.store(), runtime).ok()?;
        let answer = |account: Option<&str>| {
            use wefton_sign_in::login_health::ProbeOutcome;
            match self.check_kept(runtime, account) {
                ProbeOutcome::Ok => SignIn::Ok,
                ProbeOutcome::NotLoggedIn | ProbeOutcome::Revoked | ProbeOutcome::RefreshReused => {
                    SignIn::Expired
                }
                ProbeOutcome::Unknown(code) => SignIn::Unchecked(Unchecked::from_code(&code)),
            }
        };
        if accounts.is_empty() {
            return Some(answer(None));
        }
        let answers: Vec<SignIn> = accounts
            .iter()
            .map(|account| answer(Some(&account.login_ref)))
            .collect();
        Some(SignIn::of_accounts(&answers))
    }

    pub(crate) fn sign_in_fact(&self, runtime: &str) -> Option<bool> {
        match self.runtime_sign_in(runtime)? {
            SignIn::Ok => Some(true),
            SignIn::Expired => Some(false),
            SignIn::Unchecked(_) | SignIn::NoCheck => None,
        }
    }

    /// Remember the sign-in state per runtime (`sign-in-checks`), one
    /// store write per change: a refused or timed-out check leaves its
    /// line in audit.log, steady states cost nothing. Best effort:
    /// recording never fails a check, a spawn, or a status read.
    fn record_sign_in_state(&self, runtime: &str, answer: &SignIn) {
        use wefton_foundation::core_error::JsonValue;
        let state = JsonValue::String(match answer {
            SignIn::Ok => "ok".into(),
            SignIn::Expired => "refused".into(),
            SignIn::Unchecked(Unchecked::TimedOut) => "timed_out".into(),
            SignIn::Unchecked(_) => "unknown".into(),
            SignIn::NoCheck => return,
        });
        let store = self.state.store();
        let row = store.get("sign-in-checks", runtime).ok().flatten();
        if row.as_ref().and_then(|row| row.fields.get("state")) == Some(&state) {
            return;
        }
        let record = wefton_state_ports::store::InsertRecord {
            id: runtime.into(),
            fields: std::collections::BTreeMap::from([("state".to_owned(), state.clone())]),
        };
        if store.insert("sign-in-checks", &record).is_err() {
            let _ = store.update("sign-in-checks", runtime, None, &mut |row| {
                row.fields.clone_from(&record.fields);
                Ok(None)
            });
        }
        // A refused or timed-out check leaves its line in audit.log (one
        // line per change of state, like the store row). Best effort.
        if !matches!(
            answer,
            SignIn::Expired | SignIn::Unchecked(Unchecked::TimedOut)
        ) {
            return;
        }
        let held = wefton_foundation::redact::held_value_registry();
        let text = |value: &str| JsonValue::String(value.into());
        if let Ok(event) = wefton_state_ports::audit::sanitize_audit_event(
            "system:wefton",
            "login.sign_in_state_changed",
            &text(runtime),
            &text(runtime),
            &JsonValue::Object(std::collections::BTreeMap::from([(
                "state".to_owned(),
                state,
            )])),
            &held,
        ) {
            let _ = self.state.audit().append(&event, &mut |_| {});
        }
    }

    /// The sign-in answer of every runtime a queued message waits for. Only
    /// seats that the runner itself starts count: the leader is the user's own
    /// agent, and its unread messages say nothing about a start to come.
    pub(crate) fn queued_sign_in(&self, project: &str) -> Vec<(String, SignIn)> {
        use wefton_foundation::core_error::JsonValue;
        let Ok(store) = self.state.project_store(project) else {
            return Vec::new();
        };
        self.drop_doubtful(project, store);
        let Ok(messages) = store.list("messages", &|row| matches!(row.fields.get("project_id"), Some(JsonValue::String(id)) if id == project)
            && matches!(row.fields.get("delivery_state"), Some(JsonValue::String(state)) if state == "QUEUED")) else { return Vec::new(); };
        let mut runtimes = std::collections::BTreeSet::new();
        for message in messages {
            let Some(JsonValue::String(agent)) = message.fields.get("to") else {
                continue;
            };
            let Ok(Some(row)) = store.get("agents", agent) else {
                continue;
            };
            let field = |name: &str| match row.fields.get(name) {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            if field("role").is_some_and(wefton_isolation_rules::iso_policy::role_never_runs)
                || field("status") == Some("RETIRED")
            {
                continue;
            }
            if let Some(runtime) = field("runtimePluginId") {
                runtimes.insert(runtime.to_owned());
            }
        }
        runtimes
            .into_iter()
            .filter_map(|runtime| {
                let answer = self.runtime_sign_in(&runtime)?;
                Some((runtime, answer))
            })
            .collect()
    }

    /// The same as runner holds: an expired sign-in blocks the turn, one that
    /// could not be checked only says so.
    pub(crate) fn queued_holds(&self, project: &str) -> Vec<wefton_agents::runner_svc::RunnerHold> {
        use wefton_agents::runner_svc::{RunnerHold, SIGN_IN_UNCHECKED};
        self.queued_sign_in(project)
            .into_iter()
            .filter_map(|(runtime, answer)| {
                let (class, note) = match answer {
                    SignIn::Expired => ("auth", None),
                    SignIn::Unchecked(why) => {
                        let (en, zh) = why.sentences(&runtime);
                        (SIGN_IN_UNCHECKED, Some(format!("{en} / {zh}")))
                    }
                    SignIn::Ok | SignIn::NoCheck => return None,
                };
                Some(RunnerHold {
                    pool: runtime,
                    quota_group: "default".into(),
                    class: class.into(),
                    next_eligible: None,
                    agent: None,
                    note,
                })
            })
            .collect()
    }

    pub(crate) fn require(
        &self,
        runtime: &str,
        account: Option<&str>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let expired = if account.is_none() {
            self.sign_in_fact(runtime) == Some(false)
        } else {
            matches!(
                self.check(runtime, account),
                wefton_sign_in::login_health::ProbeOutcome::NotLoggedIn
                    | wefton_sign_in::login_health::ProbeOutcome::Revoked
                    | wefton_sign_in::login_health::ProbeOutcome::RefreshReused
            )
        };
        if expired {
            self.note_refused(runtime);
            let command = wefton_contracts::runtime_list::aliases::login_command(runtime)
                .unwrap_or("sign in to the runtime");
            return Err(WeftonError {
                code: ErrorCode::PluginNotReady,
                message: format!("{SIGN_IN_EXPIRED}. Sign in with: {command}"),
                details: [
                    (
                        "reason".into(),
                        JsonValue::String("runtime_sign_in_required".into()),
                    ),
                    ("command".into(), JsonValue::String(command.into())),
                ]
                .into(),
            });
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    fn probe(&self, _: &str, _: Option<&str>) -> wefton_sign_in::login_health::ProbeOutcome {
        wefton_sign_in::login_health::ProbeOutcome::Unknown(
            Unchecked::SandboxUnavailable.code().into(),
        )
    }
}

/// The sign-in file health probes for `runtime`: wefton's own sign-in
/// under `<data_dir>/logins/<vendor>/`, never the person's terminal
/// sign-in. `None` elsewhere, as before.
#[cfg(target_os = "linux")]
pub(crate) fn probe_login_file_in(
    runtime: &str,
    data_dir: &std::path::Path,
) -> Option<std::path::PathBuf> {
    if !matches!(runtime, "openai.codex" | "meta.muse" | "xai.grok") {
        return None;
    }
    wefton_execution_ports::person_login::wefton_login_primary_file(runtime, data_dir)
}

/// What a login-health probe needs beyond the common words.
#[cfg(target_os = "linux")]
#[derive(Clone, Default)]
pub struct LoginProbeExtra<'a> {
    pub share_host_network: bool,
    pub mount_prefix: &'a [String],
    pub prepared_ro_bind: Option<(std::path::PathBuf, String)>,
}

/// The bubblewrap arguments of a login-health probe, without the
/// base of every sandbox: the runtime's own binary at
/// `/opt/wefton/runtime` with its sign-in file bound beside it. The
/// caller pinned the binary and holds the descriptors.
/// Public for the border test, which runs its hostile probe through
/// these same words.
#[cfg(target_os = "linux")]
pub fn login_probe_argv(
    exe_fd: u32,
    auth_fd: u32,
    guest_dir: &str,
    guest_file: &str,
    env_key: Option<(&str, &str)>,
    arguments: &[&str],
) -> Vec<String> {
    login_words(
        exe_fd,
        auth_fd,
        guest_dir,
        guest_file,
        env_key,
        arguments,
        &LoginProbeExtra::default(),
    )
}

/// [`login_probe_argv`] with extra words. A probe that shares the host
/// network hears no abstract socket of the host, like every other launch
/// on a shared network, or it is refused.
#[cfg(target_os = "linux")]
pub fn login_probe_argv_with(
    exe_fd: u32,
    auth_fd: u32,
    guest_dir: &str,
    guest_file: &str,
    env_key: Option<(&str, &str)>,
    arguments: &[&str],
    extra: &LoginProbeExtra<'_>,
) -> Result<Vec<String>, &'static str> {
    let mut argv = login_words(
        exe_fd, auth_fd, guest_dir, guest_file, env_key, arguments, extra,
    );
    if extra.share_host_network {
        wefton_isolation_backends::desktop_launch::scope_shared_network_argv(&mut argv)?;
    }
    Ok(argv)
}

#[cfg(target_os = "linux")]
fn login_words(
    exe_fd: u32,
    auth_fd: u32,
    guest_dir: &str,
    guest_file: &str,
    env_key: Option<(&str, &str)>,
    arguments: &[&str],
    extra: &LoginProbeExtra<'_>,
) -> Vec<String> {
    // The words without the base of every sandbox: the sealed start
    // (production) or the sealed test command (the border) puts the
    // namespaces on, shared for a grok probe, isolated otherwise.
    let mut argv = wefton_contracts::sandbox_role::sandbox_system();
    // Wefton's own mark, first: the wall believes only it.
    argv.splice(0..0, wefton_contracts::sandbox_role::sandbox_mark_argv());
    argv.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--dir",
            "/opt",
            "--dir",
            "/opt/wefton",
            "--dir",
            "/work",
            "--dir",
            "/tmp/.config",
            "--dir",
            guest_dir,
        ]
        .into_iter()
        .map(str::to_string),
    );
    if !extra.mount_prefix.is_empty() {
        argv.extend(extra.mount_prefix.iter().cloned());
    }
    if let Some((source, destination)) = &extra.prepared_ro_bind {
        argv.extend([
            "--ro-bind".into(),
            source.to_string_lossy().into_owned(),
            destination.clone(),
        ]);
    }
    if let Some((name, value)) = env_key {
        argv.extend(["--setenv".into(), name.into(), value.into()]);
    }
    argv.extend([
        "--ro-bind".into(),
        format!("/proc/self/fd/{exe_fd}"),
        "/opt/wefton/runtime".into(),
        "--ro-bind".into(),
        format!("/proc/self/fd/{auth_fd}"),
        guest_file.into(),
        "--chdir".into(),
        "/tmp".into(),
        "--".into(),
        "/opt/wefton/runtime".into(),
    ]);
    argv.extend(arguments.iter().map(|argument| (*argument).to_string()));
    argv
}

#[cfg(target_os = "linux")]
impl RuntimeLoginHealth {
    fn probe(
        &self,
        runtime: &str,
        account: Option<&str>,
    ) -> wefton_sign_in::login_health::ProbeOutcome {
        self.probe_inner(runtime, account).unwrap_or_else(|why| {
            wefton_sign_in::login_health::ProbeOutcome::Unknown(why.code().into())
        })
    }

    fn probe_inner(
        &self,
        runtime: &str,
        account: Option<&str>,
    ) -> Result<wefton_sign_in::login_health::ProbeOutcome, Unchecked> {
        use Unchecked::{
            ProgramChanged, ProgramMissing, SandboxUnavailable, SignInFileUnavailable,
        };
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        use wefton_contracts::proto_vocab::PluginState;
        use wefton_execution_ports::bounded_run::{
            BoundedCleanup, PortResult, run_port_bounded_input,
        };
        use wefton_execution_ports::process::{
            ControlFdPurpose, InheritedFd, ProcessSpawnRequest, SpawnControls,
        };
        use wefton_sign_in::login_health::classify_probe_output;

        let (arguments, input, guest_dir, guest_file, env_key) = match runtime {
            "openai.codex" => (vec!["-c", "cli_auth_credentials_store=file", "app-server"], b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"wefton\",\"version\":\"1\"}}}\n{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"account/read\",\"params\":{\"refreshToken\":false}}\n".as_slice(), "/tmp/.codex", "/tmp/.codex/auth.json", Some(("CODEX_HOME", "/tmp/.codex"))),
            "meta.muse" => (vec!["usage", "--json"], &[][..], "/tmp/.config/muse", "/tmp/.config/muse/auth.json", None),
            "xai.grok" => (vec!["usage", "--json"], &[][..], "/tmp/.grok", "/tmp/.grok/auth.json", Some(("GROK_HOME", "/tmp/.grok"))),
            _ => return Err(Unchecked::UnreadableAnswer),
        };
        let entry = wefton_plugins::registry::n01_registry_file::inventory(self.state.filesystem())
            .map_err(|_| ProgramMissing)?
            .into_iter()
            .find(|entry| entry.id == runtime && entry.state == PluginState::Ready)
            .ok_or(ProgramMissing)?;
        let binary = std::path::PathBuf::from(entry.path.ok_or(ProgramMissing)?);
        let host = wefton_host_state::platform_scope::platform_scope(&self.data_dir)
            .map_err(|_| SandboxUnavailable)?;
        let admitted =
            super::runtime_launch::admitted_identity(self.state.as_ref(), &host.data_dir_identity);
        let mut identities = super::n01_sessions::admitted_identities(
            self.state.as_ref(),
            &host.data_dir_identity,
            &admitted,
            self.clock.now(),
        );
        if runtime == "xai.grok" {
            identities.extend(super::n01_sessions::launch_registry(&admitted));
        }
        let expected = identities.iter().find(|item| {
            item.runtime_id == runtime
                && item.os == std::env::consts::OS
                && item.arch == std::env::consts::ARCH
        });
        let expected = expected.ok_or(ProgramChanged)?;
        let pinned = super::host_pin::pin_with_deadline(
            &binary,
            std::time::Instant::now() + std::time::Duration::from_secs(3),
        )
        .map_err(|_| ProgramMissing)?;
        if pinned.hash() != expected.binary_hash {
            return Err(ProgramChanged);
        }
        // The probe starts the installed CLI, so it holds the install's
        // shared run lock like a turn; an uninstall, fetch or remove sees
        // it busy. Busy waits out the lock; without OFD locks the probe
        // runs unprotected.
        let install = wefton_host_state::run_locks::install_for_digest(&expected.binary_hash)
            .ok_or(ProgramChanged)?;
        let _lease = match wefton_isolation_backends::run_lease_sync::start_installed(
            &wefton_isolation_backends::run_lease_sync::InstalledStart {
                data_dir: self.data_dir.clone(),
                runtime: runtime.to_owned(),
                install,
            },
        ) {
            Ok(guard) => guard,
            Err(wefton_host_state::run_locks::TakeError::Busy) => {
                return Err(Unchecked::TimedOut);
            }
            Err(_) => return Err(SandboxUnavailable),
        };
        let login = self.sign_in_file(runtime, account)?;
        if account.is_none()
            && let Err(_) =
                wefton_isolation_backends::login_holder::check_rights(&self.data_dir, runtime)
        {
            return Err(SignInFileUnavailable);
        }
        if super::host_pin::path_has_reparse(&login) {
            return Err(SignInFileUnavailable);
        }
        // Settle a crashed turn's dead seat first; the holder opens under that lock.
        let _settled = if account.is_none() {
            wefton_isolation_backends::login_holder::settle_dead_private_seats(
                &self.data_dir,
                runtime,
                wefton_isolation_backends::login_holder::LockCaller::Probe,
            )
        } else {
            None
        };
        let auth = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&login)
        {
            Ok(auth) => auth,
            // Wefton owns `<data_dir>/logins/<vendor>/`: missing file
            // means never signed in for all built-in vendors.
            Err(error)
                if account.is_none()
                    && error.kind() == std::io::ErrorKind::NotFound
                    && wefton_execution_ports::person_login::wefton_login(
                        runtime,
                        &self.data_dir,
                    )
                    .is_some() =>
            {
                return Ok(wefton_sign_in::login_health::ProbeOutcome::NotLoggedIn);
            }
            Err(_) => return Err(SignInFileUnavailable),
        };
        let metadata = auth.metadata().map_err(|_| SignInFileUnavailable)?;
        let owner = std::fs::metadata(&self.data_dir).map_err(|_| SignInFileUnavailable)?;
        if !metadata.is_file() || metadata.uid() != owner.uid() {
            return Err(SignInFileUnavailable);
        }
        drop(_settled);

        struct Registered(wefton_execution_ports::process::ControlFdRef);
        impl Drop for Registered {
            fn drop(&mut self) {
                wefton_process::process_group::controls::unregister(&self.0);
            }
        }
        let executable = Registered(
            wefton_process::process_group::controls::register(
                std::fs::File::open(pinned.launch())
                    .map_err(|_| SandboxUnavailable)?
                    .into(),
            )
            .map_err(|_| SandboxUnavailable)?,
        );
        let credential = Registered(
            wefton_process::process_group::controls::register(auth.into())
                .map_err(|_| SandboxUnavailable)?,
        );
        let exe_fd = wefton_process::process_group::controls::fd_number(&executable.0)
            .ok_or(SandboxUnavailable)?;
        let auth_fd = wefton_process::process_group::controls::fd_number(&credential.0)
            .ok_or(SandboxUnavailable)?;
        // The lock never enters the sandbox: no descriptor of the lock
        // file goes to bwrap, none is inheritable. The host holds the
        // shared lock (taken above) until the wait below has ended.
        let bwrap = super::n01_process::recorded_bubblewrap(&self.data_dir)
            .map_err(|_| SandboxUnavailable)?;
        let mut mount_prefix = Vec::new();
        let mut prepared_ro_bind = None;
        if runtime == "xai.grok" {
            for (key, value) in wefton_contracts::runtime_start::no_update_env(runtime) {
                mount_prefix.extend(["--setenv".into(), key, value]);
            }
            let mut net_cmd = std::process::Command::new("network-files-args");
            if wefton_isolation_backends::bwrap_launch::network_files::bind_at_paths(&mut net_cmd)
                .is_ok()
            {
                mount_prefix.extend(
                    net_cmd
                        .get_args()
                        .map(|arg| arg.to_string_lossy().into_owned()),
                );
            }
            if let Ok(wefton_isolation_backends::runtime_prepared::PrepareOutcome::Ready(
                prepared,
            )) = wefton_isolation_backends::runtime_prepared::ensure_prepared(
                &self.data_dir,
                runtime,
                &expected.runtime_version,
                &expected.binary_hash,
                std::path::Path::new(pinned.launch()),
                &bwrap,
            ) {
                prepared_ro_bind = Some((
                    prepared.source.clone(),
                    format!("/tmp/{}", prepared.guest_suffix.display()),
                ));
            }
        }
        let argv = login_probe_argv_with(
            exe_fd,
            auth_fd,
            guest_dir,
            guest_file,
            env_key,
            &arguments,
            &LoginProbeExtra {
                share_host_network: runtime == "xai.grok",
                mount_prefix: &mount_prefix,
                prepared_ro_bind,
            },
        )
        .map_err(|_| SandboxUnavailable)?;
        let inherited_fds = vec![
            InheritedFd {
                target: exe_fd,
                source: executable.0.clone(),
                purpose: ControlFdPurpose::MountSource,
            },
            InheritedFd {
                target: auth_fd,
                source: credential.0.clone(),
                purpose: ControlFdPurpose::MountSource,
            },
        ];
        let request = ProcessSpawnRequest {
            command: bwrap.to_str().ok_or(SandboxUnavailable)?.into(),
            argv,
            cwd: self.data_dir.clone(),
            environment: Default::default(),
            controls: SpawnControls {
                inherited_fds,
                ..SpawnControls::none()
            },
            deadline: PlatformDeadline {
                operation_id: "runtime-login-health".into(),
                phase: "probe".into(),
                remaining_ms: if runtime == "xai.grok" { 10_000 } else { 2500 },
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        // A probe is a sandbox start like any other: it stands on the
        // base of every sandbox, runs in a scope with the fixed small
        // helper budget, and carries the product syscall filter. No base,
        // no scope or no filter, no probe; both seals stay alive until
        // the run returns. The grok probe shares the host network on its
        // base, like its words say; any other probe is isolated.
        let networked = runtime == "xai.grok";
        let based =
            wefton_isolation_backends::sealed_command::SealedRequest::new(request, networked)
                .ok_or(SandboxUnavailable)?;
        let filter = wefton_isolation_backends::bwrap_launch::SealedFilter::create()
            .map_err(|_| Unchecked::SandboxUnavailable)?;
        let sealed = wefton_isolation_backends::bwrap_launch::PreparedBwrap::seal(
            based.request().clone(),
            wefton_isolation_backends::bwrap_launch::ScopeLimits::probe(),
            &filter,
            0,
            &[],
        )
        .map_err(|_| Unchecked::SandboxUnavailable)?;
        let PortResult::Completed(outcome) =
            run_port_bounded_input(self.process.as_ref(), sealed.request(), input.to_vec())
        else {
            return Err(SandboxUnavailable);
        };
        if outcome.timed_out {
            let tail = super::early_exit_log::clean_tail(&String::from_utf8_lossy(&outcome.stderr));
            super::early_exit_log::record(
                &self.data_dir,
                runtime,
                Some("login-check"),
                outcome.exit_code.map(i64::from),
                None,
                (!tail.is_empty()).then_some(tail.as_str()),
            );
            return Err(Unchecked::TimedOut);
        }
        if outcome.cleanup != BoundedCleanup::VerifiedDead || outcome.wait_failed {
            return Err(Unchecked::CleanupUnconfirmed);
        }
        if outcome.output_error || outcome.stdout_truncated {
            return Err(Unchecked::UnreadableAnswer);
        }
        // bubblewrap says why it could not build the sandbox before the runtime starts.
        if outcome.exit_code != Some(0) && outcome.stderr.starts_with(b"bwrap:") {
            let tail = super::early_exit_log::clean_tail(&String::from_utf8_lossy(&outcome.stderr));
            super::early_exit_log::record(
                &self.data_dir,
                runtime,
                Some("login-check"),
                outcome.exit_code.map(i64::from),
                None,
                (!tail.is_empty()).then_some(tail.as_str()),
            );
            return Err(SandboxUnavailable);
        }
        let mut output = outcome.stdout;
        output.push(b'\n');
        output.extend(outcome.stderr.iter().copied());
        let exit_code = outcome.exit_code.ok_or(Unchecked::CleanupUnconfirmed)?;
        Ok(
            match classify_probe_output(runtime, exit_code, &String::from_utf8_lossy(&output)) {
                wefton_sign_in::login_health::ProbeOutcome::Unknown(_) => {
                    let tail = super::early_exit_log::clean_tail(&String::from_utf8_lossy(
                        &outcome.stderr,
                    ));
                    super::early_exit_log::record(
                        &self.data_dir,
                        runtime,
                        Some("login-check"),
                        Some(i64::from(exit_code)),
                        None,
                        (!tail.is_empty()).then_some(tail.as_str()),
                    );
                    return Err(Unchecked::UnreadableAnswer);
                }
                answer => {
                    if matches!(answer, wefton_sign_in::login_health::ProbeOutcome::Ok) {
                        super::early_exit_log::clear(&self.data_dir, runtime);
                    }
                    answer
                }
            },
        )
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_kept_answer_holds_until_its_basis_or_its_age_changes() {
        use std::time::Duration;
        use wefton_sign_in::login_health::ProbeOutcome;
        let kept = |outcome| Kept {
            basis: "a".into(),
            asked: std::time::Duration::ZERO,
            outcome,
        };
        for (outcome, minutes, holds) in [
            (ProbeOutcome::Ok, 9, true),
            (ProbeOutcome::Ok, 11, false),
            (ProbeOutcome::Unknown("timed_out".into()), 9, true),
            (ProbeOutcome::NotLoggedIn, 0, true),
            (ProbeOutcome::NotLoggedIn, 1, false),
        ] {
            let kept = kept(outcome);
            assert_eq!(kept.holds("a", Duration::from_secs(60 * minutes)), holds);
            assert!(!kept.holds("b", Duration::ZERO));
        }
    }

    /// A data folder with one codex reviewer, and an answer "signed in" kept
    /// for it while its sign-in file stays as it is.
    struct Kept10Minutes {
        _root: tempfile::TempDir,
        health: RuntimeLoginHealth,
        key: (std::path::PathBuf, String, Option<String>),
    }

    const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
    const REVIEWER: &str = "agent_0123456789abcdef0123456789abcdef";
    const CODEX: &str = "openai.codex";

    impl Kept10Minutes {
        fn new() -> Self {
            Self::with_boot_now(Arc::new(wefton_process::clock::since_boot))
        }

        fn with_boot_now(boot_now: Arc<dyn Fn() -> std::time::Duration + Send + Sync>) -> Self {
            use wefton_foundation::core_error::JsonValue;
            use wefton_sign_in::login_health::ProbeOutcome;
            let root = tempfile::tempdir().unwrap();
            let data_dir = root.path().canonicalize().unwrap();
            let state = crate::web_fetch::open_state_ports(&data_dir).unwrap();
            let text = |value: &str| JsonValue::String(value.into());
            let row = |id: &str, fields: Vec<(&str, JsonValue)>| {
                wefton_state_ports::store::InsertRecord {
                    id: id.into(),
                    fields: fields
                        .into_iter()
                        .map(|(name, value)| (name.to_owned(), value))
                        .collect(),
                }
            };
            state
                .store()
                .insert("projects", &row(PROJECT, vec![("name", text("p"))]))
                .unwrap();
            let project = state.project_store(PROJECT).unwrap();
            let agent = vec![("runtimePluginId", text(CODEX)), ("role", text("reviewer"))];
            project.insert("agents", &row(REVIEWER, agent)).unwrap();
            let health = RuntimeLoginHealth::new(
                state,
                Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                    false,
                )),
                Arc::new(wefton_process::clock::NativeClock),
                data_dir.clone(),
            )
            .with_boot_now(boot_now.clone());
            let key = (data_dir, CODEX.to_owned(), None);
            let kept = Kept {
                basis: health.basis(CODEX, None),
                asked: boot_now(),
                outcome: ProbeOutcome::Ok,
            };
            kept_answers().answers.insert(key.clone(), kept);
            let this = Self {
                _root: root,
                health,
                key,
            };
            assert!(!this.asked_anew(), "the answer is kept at first");
            this
        }

        /// Asks as the assignment of a review does. No program is installed
        /// here, so an answer that is asked anew is no longer "signed in".
        fn asked_anew(&self) -> bool {
            use wefton_execution_ports::runtime_sign_in::RuntimeSignInPort as _;
            SignInState::over(self.health.clone()).signed_out(CODEX);
            kept_answers().answers[&self.key].outcome
                != wefton_sign_in::login_health::ProbeOutcome::Ok
        }

        fn failed_start(&self, collection: &str, words: &str) {
            use wefton_foundation::core_error::JsonValue;
            let text = |value: &str| JsonValue::String(value.into());
            let fields = [
                ("agent_id".to_owned(), text(REVIEWER)),
                (words.to_owned(), text("Sign-in expired. Sign in with: x")),
            ];
            let row = wefton_state_ports::store::InsertRecord {
                id: "msg_1".into(),
                fields: fields.into(),
            };
            let store = self.health.state.project_store(PROJECT).unwrap();
            store.insert(collection, &row).unwrap();
        }
    }

    #[test]
    fn a_start_refused_for_the_sign_in_drops_the_kept_answer_everywhere() {
        // The refusing start runs in another program: its row says it.
        let kept = Kept10Minutes::new();
        kept.health.note_refused(CODEX);
        assert!(kept.asked_anew());
    }

    #[test]
    fn a_turn_that_failed_for_the_sign_in_drops_the_kept_answer() {
        for (collection, words) in [
            ("runner-wake-pauses", "cause"),
            ("runner-wake-failures", "error"),
        ] {
            let kept = Kept10Minutes::new();
            kept.failed_start(collection, words);
            assert!(kept.asked_anew(), "{collection}");
        }
    }

    #[test]
    fn an_answer_does_not_outlive_the_sleep_of_the_computer() {
        // Fixed clock values, never the host's uptime: the answer was
        // asked eleven sleep-inclusive minutes ago, past the ten-minute
        // keep — green however recently the computer was switched on.
        let now = std::time::Duration::from_secs(20 * 60);
        let kept = Kept10Minutes::with_boot_now(Arc::new(move || now));
        kept_answers().answers.get_mut(&kept.key).unwrap().asked = now
            .checked_sub(std::time::Duration::from_secs(11 * 60))
            .unwrap();
        assert!(kept.asked_anew());
    }

    #[test]
    fn a_changed_file_has_another_mark() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("sign-in");
        let none = file_mark(&file);
        std::fs::write(&file, "one").unwrap();
        let first = file_mark(&file);
        assert_eq!(first, file_mark(&file));
        // The same length, put in place as a sign-in program does it.
        std::fs::write(folder.path().join("new"), "two").unwrap();
        std::fs::rename(folder.path().join("new"), &file).unwrap();
        assert!(none != first && first != file_mark(&file));
    }

    struct Recording;
    impl wefton_sign_in::signin_record::SigninRecordingPort for Recording {
        fn write(
            &self,
            _: wefton_sign_in::signin_record::SigninRecordingDestination,
            _: &wefton_foundation::signin_record_value::SanitizedSigninRecord,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn login_owners_forward_verification_to_filesystem() {
        use wefton_feature_ports::compose::{
            ServiceGraphProfile, service_graph_with_profile, service_handles,
        };
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: root.path().into(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
        let handles = Arc::new(service_handles(&graph));
        let (state, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
        let (execution, _) =
            super::super::execution_inputs::create(&handles, &context, &state, None).unwrap();
        let inputs = wefton_sign_in::signin_login::SigninInputs {
            login_table: wefton_foundation::core_error::JsonValue::Null,
            cli_aliases: Default::default(),
            monotonic_now: Arc::new(|| std::time::Duration::ZERO),
            bounds: wefton_sign_in::signin_login::LoginBounds {
                phase_ms: 1,
                lifetime_ms: 2,
                dispose_ms: 3,
            },
            redaction: wefton_foundation::signin_redact::SigninRedactionPolicy {
                trusted_log_paths: vec![],
            },
            held: state.held.clone(),
            recorded_sandbox: Arc::new(|_| Ok(None)),
        };
        let owners = login_owners(
            &state,
            &execution,
            handles.clone(),
            Arc::new(Recording),
            inputs,
        );
        let error = owners
            .verify_login_file(
                "codex",
                root.path(),
                "missing",
                std::time::UNIX_EPOCH,
                std::time::UNIX_EPOCH,
            )
            .unwrap_err();
        assert_eq!(error.message, "human login required: wefton login codex");
        std::fs::write(root.path().join("credential"), b"test fixture").unwrap();
        assert!(
            owners
                .verify_login_file(
                    "codex",
                    root.path(),
                    "credential",
                    std::time::UNIX_EPOCH,
                    std::time::SystemTime::now()
                )
                .is_ok()
        );
        std::os::unix::fs::symlink("credential", root.path().join("link")).unwrap();
        assert!(
            owners
                .verify_login_file(
                    "codex",
                    root.path(),
                    "link",
                    std::time::UNIX_EPOCH,
                    std::time::SystemTime::now()
                )
                .is_err()
        );
        let _ = &owners.inventory;
    }

    /// A refused or timed-out check is remembered per runtime, one store
    /// write per change of state (audit.log keeps the line); a steady
    /// state costs no write.
    #[test]
    fn sign_in_states_are_recorded_once_per_change() {
        use wefton_foundation::core_error::JsonValue;
        let kept = Kept10Minutes::new();
        let store = kept.health.state.store();
        let text = |value: &str| JsonValue::String(value.into());
        kept.health.record_sign_in_state(CODEX, &SignIn::Ok);
        let row = store.get("sign-in-checks", CODEX).unwrap().unwrap();
        assert_eq!(row.fields.get("state"), Some(&text("ok")));
        let first = row.version;
        kept.health.record_sign_in_state(CODEX, &SignIn::Ok);
        assert_eq!(
            store.get("sign-in-checks", CODEX).unwrap().unwrap().version,
            first,
            "a steady state costs no write"
        );
        kept.health.record_sign_in_state(CODEX, &SignIn::Expired);
        let row = store.get("sign-in-checks", CODEX).unwrap().unwrap();
        assert_eq!(row.fields.get("state"), Some(&text("refused")));
        assert_ne!(row.version, first, "a change of state writes");
        kept.health
            .record_sign_in_state(CODEX, &SignIn::Unchecked(Unchecked::TimedOut));
        assert_eq!(
            store
                .get("sign-in-checks", CODEX)
                .unwrap()
                .unwrap()
                .fields
                .get("state"),
            Some(&text("timed_out"))
        );
        kept.health.record_sign_in_state(CODEX, &SignIn::NoCheck);
        assert_eq!(
            store
                .get("sign-in-checks", CODEX)
                .unwrap()
                .unwrap()
                .fields
                .get("state"),
            Some(&text("timed_out")),
            "nothing checked, nothing recorded"
        );
    }

    #[test]
    fn login_check_failure_audits_state_change() {
        let kept = Kept10Minutes::new();
        let audits = || {
            kept.health
                .state
                .audit()
                .read_actions(&["login.sign_in_state_changed"], &mut |_| {})
                .unwrap()
        };
        assert!(audits().is_empty());
        kept.health.record_sign_in_state(CODEX, &SignIn::Ok);
        assert!(audits().is_empty(), "a good check audits nothing");
        kept.health.record_sign_in_state(CODEX, &SignIn::Expired);
        assert_eq!(audits().len(), 1, "a refused check leaves one audit line");
        kept.health.record_sign_in_state(CODEX, &SignIn::Expired);
        assert_eq!(audits().len(), 1, "a steady state costs no line");
        kept.health
            .record_sign_in_state(CODEX, &SignIn::Unchecked(Unchecked::TimedOut));
        assert_eq!(audits().len(), 2, "a timed-out check leaves its line");
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn inject_sign_in_waiting(
    report: &str,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    projects: &[String],
    data_dir: &std::path::Path,
) -> String {
    let health = RuntimeLoginHealth::new(
        state,
        std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        std::sync::Arc::new(wefton_process::clock::NativeClock),
        data_dir.to_path_buf(),
    );
    let mut rows = Vec::new();
    let mut unchecked = Vec::new();
    for project in projects {
        for (runtime, answer) in health.queued_sign_in(project) {
            match answer {
                SignIn::Unchecked(why) => {
                    let mut row = why.json(&runtime);
                    row["project"] = project.as_str().into();
                    unchecked.push(row);
                }
                SignIn::Expired => {
                    if let Some(command) =
                        wefton_contracts::runtime_list::aliases::login_command(&runtime)
                    {
                        rows.push(serde_json::json!({"project": project, "runtime": runtime, "command": command}));
                    }
                }
                SignIn::Ok | SignIn::NoCheck => {}
            }
        }
    }
    let mut added = String::new();
    let left = crate::runner_left_over::rows(health.state.as_ref(), projects);
    for (key, list) in [
        ("signInWaiting", rows),
        ("signInUnchecked", unchecked),
        ("endedNotCleared", left),
    ] {
        if !list.is_empty() {
            added.push_str(&format!("\"{key}\":{},", serde_json::Value::Array(list)));
        }
    }
    if added.is_empty() {
        return report.to_owned();
    }
    match report.strip_prefix('{') {
        Some("}") => format!("{{{}}}", added.trim_end_matches(',')),
        Some(rest) => format!("{{{added}{rest}"),
        None => report.to_owned(),
    }
}

/// What review assignment asks, from the kept answers.
pub(crate) struct SignInState {
    health: RuntimeLoginHealth,
}

impl SignInState {
    pub(crate) fn of(
        state: &wefton_state_ports::compose::StateInputs,
        execution: &wefton_execution_ports::compose::ExecutionInputs,
    ) -> std::sync::Arc<Self> {
        Self::over(RuntimeLoginHealth::new(
            state.state.clone(),
            execution.process.clone(),
            execution.clock.clone(),
            state.data_dir.clone(),
        ))
    }

    /// For a command that has the store and the data folder only.
    pub(crate) fn native(
        state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        data_dir: &std::path::Path,
    ) -> std::sync::Arc<Self> {
        Self::over(RuntimeLoginHealth::new(
            state,
            std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
            std::sync::Arc::new(wefton_process::clock::NativeClock),
            data_dir.to_path_buf(),
        ))
    }

    fn over(health: RuntimeLoginHealth) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { health })
    }

    pub(crate) fn signed_in(&self, runtime_id: &str) -> Option<bool> {
        let state = &self.health.state;
        let projects = state.store().list("projects", &|_| true);
        for project in projects.unwrap_or_default() {
            if let Ok(store) = state.project_store(&project.id) {
                self.health.drop_doubtful(&project.id, store);
            }
        }
        self.health.sign_in_fact(runtime_id)
    }
}

impl wefton_execution_ports::runtime_sign_in::RuntimeSignInPort for SignInState {
    fn signed_out(&self, runtime_id: &str) -> bool {
        self.signed_in(runtime_id) == Some(false)
    }
}
