//! Paid models need a Yes in hand: no consent token, no way to pi.
//!
//! A [`PaidConsent`] is the only proof that per-token (API-key) models may
//! be used. It comes from the
//! stored Yes, or from a Yes given now by a named person on the host — the
//! same bar as `api-route require_person` ([`wefton_cli::person::admit_person`], shared by
//! both). Every function that fetches, unpacks, probes, admits, registers,
//! renews or starts `pi.pi`, or uses a stored key, or sends a billable
//! check, takes it as an argument (`None` means no consent in hand, and pi
//! is refused); what forgets the argument does not compile. There is no
//! boolean consent flag anywhere outside this module, and no filter that
//! hides a pi row after it was probed or admitted.
use std::path::{Path, PathBuf};

use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

fn disabled() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "Per-token models are disabled. Choose a subscription runtime or have a person choose Pi in setup and enable routing.allow_api_key_models in the project. / 按量付費模型已停用，請選擇訂閱制執行環境，或由本人在設定中選擇 Pi 並在專案中啟用。".into(),
        details: [("reason".into(), JsonValue::String("api_key_models_disabled".into()))].into(),
    }
}

pub(crate) const RENAME_DATA_DIR: &str =
    "Rename the data folder: its name cannot be typed in a command.";

pub(crate) const RENAME_DATA_DIR_ZH: &str = "請重新命名資料夾，因為無法在指令中輸入目前的名稱。";

fn rename_refusal() -> WeftonError {
    WeftonError {
        message: format!(
            "Per-token models are disabled. {RENAME_DATA_DIR} / 按量付費模型已停用。{RENAME_DATA_DIR_ZH}"
        ),
        ..disabled()
    }
}

pub(crate) fn untypeable(data: &Path) -> bool {
    data.to_str().is_none_or(|dir| dir.contains('\n'))
}

// The quoted folder for a printed line (bytes outside UTF-8 as octal);
// readiness lines pass only flag- or env-selected folders, consent pins all.
pub(crate) fn dir_flag(data: &Path) -> String {
    match data.to_str() {
        Some(dir) => wefton_foundation::next_command::quote(dir),
        None => {
            wefton_foundation::next_command::quote_posix_bytes(data.as_os_str().as_encoded_bytes())
        }
    }
}

pub(crate) fn setup_pi_line(data: &Path) -> String {
    if untypeable(data) {
        return RENAME_DATA_DIR.to_owned();
    }
    let mut line = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
        .flag("runtime", "pi")
        .to_string();
    line.push_str(" --data-dir ");
    line.push_str(&dir_flag(data));
    line
}

// No stored Yes: the setup line is the one missing line.
fn setup_line_refusal(data: &Path) -> WeftonError {
    if untypeable(data) {
        return rename_refusal();
    }
    let line = setup_pi_line(data);
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!(
            "Per-token models are disabled. To use Pi, have a person choose Pi in setup by running `{line}` in a terminal and answering y. / 按量付費模型已停用。要使用 Pi，請本人在設定中選擇 Pi：在終端機執行 `{line}` 並回答 y。"
        ),
        details: [(
            "reason".into(),
            JsonValue::String("api_key_models_disabled".into()),
        )]
        .into(),
    }
}

// The project says off: the project line is the one missing line. Only a
// person may run it (person-only limits path); an agent is refused at the write.
fn project_line_refusal(project: &str, data: &Path) -> WeftonError {
    if untypeable(data) {
        return WeftonError {
            message: format!(
                "Per-token models are off for this project. {RENAME_DATA_DIR} / 此專案已關閉按量付費模型。{RENAME_DATA_DIR_ZH}"
            ),
            ..disabled()
        };
    }
    let mut line = wefton_contracts::printed_commands::PrintedCommand::limits_set_for(
        "routing.allow_api_key_models=true",
        project,
        "human:<name>",
    )
    .render("wefton");
    line.push_str(" --data-dir ");
    line.push_str(&dir_flag(data));
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!(
            "Per-token models are off for this project: have a person run `{line}`; the setup Yes (choose Pi in setup) already covers projects that say nothing. / 此專案已關閉按量付費模型：請本人執行 `{line}`；設定的 Yes 已涵蓋未表態的專案。"
        ),
        details: [(
            "reason".into(),
            JsonValue::String("api_key_models_disabled".into()),
        )]
        .into(),
    }
}

pub(crate) const PI_CONSENT_REASON: &str = "api_key_models_disabled";
pub(crate) const PI_CONSENT_MESSAGE: &str = "To use Pi, have a person run `wefton setup --runtime pi` in a terminal and answer y: that is the Yes to paid-by-use API keys. / 若要使用 Pi，請本人在終端機執行 `wefton setup --runtime pi` 並回答 y：這就是對按用量計費 API 說「是」。";
pub(crate) const PI_PERSON_MESSAGE: &str = "Only a person can choose Pi in setup: choosing it is the Yes to paid-by-use API keys. / 只有本人能在設定中選擇 Pi：選它就是對按用量計費 API 說「是」。";

// The pi refusal for a declined question: nothing was changed.
pub(crate) fn pi_refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Pi setup declined at the paid-use question; nothing was changed. / 已在付費問題拒絕 Pi 設定；未變更任何設定。".into(),
        details: [("reason".into(), JsonValue::String("api_key_models_declined".into()))].into(),
    }
}

// The pi consent refusal for this folder: names the one line the person types.
pub(crate) fn pi_consent_error(data: &Path) -> WeftonError {
    if untypeable(data) {
        return WeftonError {
            code: ErrorCode::InvalidInput,
            ..rename_refusal()
        };
    }
    let mut error = pi_refusal();
    error.message = format!(
        "To use Pi, have a person run `{line}` in a terminal and answer y: that is the Yes to paid-by-use API keys. / 若要使用 Pi，請本人在終端機執行 `{line}` 並回答 y：這就是對按用量計費 API 說「是」。",
        line = setup_pi_line(data)
    );
    error
        .details
        .insert("reason".into(), JsonValue::String(PI_CONSENT_REASON.into()));
    error
}

// Proof minted from the terminal Yes itself, never from an actor flag.
pub(crate) fn grant_terminal() -> PaidConsent {
    PaidConsent {
        source: ConsentSource::PersonNow,
    }
}

// Terminal Yes or no; None when nobody can answer here, and callers refuse then.
#[cfg(target_os = "linux")]
pub(crate) fn ask_pi_terminal(actor: Option<&str>, on_worker_channel: bool) -> Option<bool> {
    use std::io::{IsTerminal as _, Write as _};
    let claim = actor.map(str::to_owned).or_else(|| {
        wefton_cli::cli_context::outside_sandbox().then(crate::app_entry::setup_flow::human_actor)
    });
    wefton_cli::person::admit_person(claim.as_deref(), on_worker_channel).ok()?;
    if !std::io::stdin().is_terminal() {
        return None;
    }
    let mut err = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
    write!(err, "pi is paid by use through your API key. Go on? [y/N] ").ok()?;
    // RedactingWriter buffers partial lines. Show the question before reading a Yes.
    err.flush().ok()?;
    Some(crate::browser_bin::read_consent_answer(&mut std::io::stdin().lock()) == Some(true))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn ask_pi_terminal(_actor: Option<&str>, _on_worker_channel: bool) -> Option<bool> {
    None
}

/// Proof that paid models may be used. The field is private, so only
/// this module can make one. Copying a
/// token in hand is fine; nothing can copy one it was never given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaidConsent {
    source: ConsentSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConsentSource {
    /// The stored answer is already Yes.
    StoredYes,
    /// A named person on the host says Yes now.
    PersonNow,
}

/// A new Yes needs the proof itself, never an actor string.
fn grant(_person: &wefton_cli::person::Person) -> PaidConsent {
    PaidConsent {
        source: ConsentSource::PersonNow,
    }
}

/// A No-to-Yes flip with no named person on the host. The caller turns it
/// into the rerun refusal with [`denied_error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConsentDenied;

fn paid_person(
    resolved_actor: Option<&str>,
    context: &GlobalContext,
) -> Result<wefton_cli::person::Person, wefton_cli::person::PersonRefused> {
    let actor = context
        .actor
        .as_deref()
        .filter(|a| a.starts_with("agent:"))
        .or(resolved_actor);
    wefton_cli::person::admit_person(actor, context.data_source == "worker-cli")
}

fn setup_allows_pi(data: &Path) -> bool {
    super::n01_project::saved_allow_api_key_models(data) == Some(true)
}

/// Consent from the stored answer alone: `Some` exactly when the stored
/// Yes is on. Turn, spawn, dispatch, check, fetch and renewal paths admit
/// through here; none of them can flip the answer.
pub(crate) fn stored_consent(data_dir: &Path) -> Option<PaidConsent> {
    setup_allows_pi(data_dir).then_some(PaidConsent {
        source: ConsentSource::StoredYes,
    })
}

// The Yes refused by name: nothing is written, the file stays byte for
// byte (same reason the setup recovery uses for a bad setup file).
fn refused_context(path: &Path) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "Cannot record the paid-use answer: {} cannot be read or decoded as the setup record; the file was left unchanged, fix it and run setup again. / 無法記錄付費答案：{} 無法讀取或解碼為設定記錄；檔案未變更，請修正後再執行設定。",
            path.display(),
            path.display()
        ),
        details: [(
            "reason".into(),
            JsonValue::String("setup_file_invalid".into()),
        )]
        .into(),
    }
}

// The one durable paid-use answer, shared by setup and fetch: merge it into
// the folder's setup record, creating a setup-shaped record for a first Yes
// (fetch asks before setup runs). Off on a fresh folder is a no-op: off is
// the default. Serialized with the setup lock; the write is atomic.
pub(crate) fn store_consent_answer(data_dir: &Path, on: bool) -> Result<(), WeftonError> {
    wefton_host_state::data_root::create_data_dir_only(data_dir)?;
    #[cfg(target_os = "linux")]
    let _held = super::setup_files::hold(data_dir)?;
    let path = data_dir.join("context.json");
    // Only really-absent counts as absent; unreadable refuses the Yes, byte for byte.
    let absent = matches!(
        std::fs::symlink_metadata(&path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    );
    let existing = wefton_foundation::fs_probe::read_regular_file_bounded(
        &path,
        wefton_contracts::setup_context::MAX_BYTES as u64,
    )
    .ok()
    .and_then(|bytes| wefton_contracts::setup_context::decode(&bytes));
    let mut doc = match existing {
        Some(doc) if doc.is_object() => doc,
        _ if !on => return Ok(()),
        _ if absent => serde_json::json!({
            "dataDir": data_dir.to_string_lossy(),
            "setupSandbox": data_dir.join("sandbox.json").to_string_lossy(),
            "answers": {"runtime": "pi.pi", "loginRuntimes": [], "environmentReady": true},
        }),
        // Present but unreadable: refuse by name, keep byte for byte.
        _ => return Err(refused_context(&path)),
    };
    if doc
        .get("answers")
        .is_none_or(|answers| !answers.is_object())
    {
        doc["answers"] = serde_json::Value::Object(Default::default());
    }
    doc["answers"]["allowApiKeyModels"] =
        serde_json::Value::String(if on { "on" } else { "off" }.into());
    let tmp = data_dir.join(format!(".context.json.{}.new", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string(&doc).unwrap_or_default() + "\n")
        .map_err(crate::n01_session_command::io_failure)?;
    std::fs::rename(&tmp, path).map_err(crate::n01_session_command::io_failure)?;
    Ok(())
}

/// Consent for a setup run: the stored answer, possibly with a new answer
/// given now (`Some(true)` asks for Yes, `Some(false)` turns it off,
/// `None` keeps what is stored). A stored Yes admits at once; turning
/// No to Yes now needs the named person on the host; anything else leaves
/// no consent in hand. Yes to No stays free.
fn resolve_setup_consent(
    confirmed: bool,
    stored_on: bool,
    requested: Option<bool>,
    resolved_actor: Option<&str>,
    context: &GlobalContext,
) -> Result<Option<PaidConsent>, ConsentDenied> {
    if requested == Some(false) || (requested == Some(true) && !confirmed) {
        return Ok(None);
    }
    if stored_on {
        return Ok(Some(PaidConsent {
            source: ConsentSource::StoredYes,
        }));
    }
    if requested == Some(true) {
        let person = paid_person(resolved_actor, context).map_err(|_| ConsentDenied)?;
        return Ok(Some(grant(&person)));
    }
    Ok(None)
}

/// The refusal for a [`ConsentDenied`]: only a person flips No to Yes,
/// with her rerun command. Nothing was changed.
pub(crate) fn denied_error(
    answers_path: Option<&Path>,
    data_dir: &Path,
    data_source: &str,
) -> WeftonError {
    if untypeable(data_dir) {
        return WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!(
                "Only a person can enable paid use. {RENAME_DATA_DIR} / 只有本人能啟用按量付費。{RENAME_DATA_DIR_ZH}"
            ),
            details: [(
                "reason".into(),
                JsonValue::String("api_key_models_human_required".into()),
            )]
            .into(),
        };
    }
    let mut rerun = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"]);
    if let Some(path) = answers_path {
        rerun = rerun.flag("answers-file", path.to_string_lossy());
    }
    rerun = rerun.raw("--confirm");
    for word in wefton_foundation::next_command::data_dir_args(data_dir, data_source) {
        rerun = rerun.arg(word);
    }
    let ask = rerun.clone().flag_raw("actor", "human:<name>");
    let ask_zh = rerun.flag_raw("actor", "human:<名稱>");
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "Only a person can turn allowApiKeyModels from off to on (--actor human:<name>): ask the person to run `{ask}`. Nothing was changed. / 只有本人能將按量付費設定從關改為開（--actor human:<名稱>）：請本人執行 `{ask_zh}`。未變更任何設定。"
        ),
        details: [(
            "reason".into(),
            JsonValue::String("api_key_models_human_required".into()),
        )]
        .into(),
    }
}

#[cfg(test)]
fn setup_answers_path(argv: &[String]) -> Result<Option<PathBuf>, WeftonError> {
    Ok(wefton_setup::n01_setup_args::parse_setup_args(argv)?
        .0
        .answers_file)
}

/// A snapshot passed from setup preflight to the sign-in front.
pub(crate) struct SetupPaidAnswers {
    pub(crate) answers_path: Option<PathBuf>,
    pub(crate) answers: JsonValue,
    pub(crate) saved: Option<serde_json::Value>,
    pub(crate) consent: Option<PaidConsent>,
}

impl SetupPaidAnswers {
    pub(crate) fn preview(&self) -> bool {
        self.consent.is_none()
            && matches!(&self.answers, JsonValue::Object(map)
            if matches!(map.get("allowApiKeyModels"), Some(JsonValue::String(value)) if value == "on"))
    }
}

pub(crate) const PREVIEW_EN: &str = "With --actor human:<name> and --confirm, setup would enable allowApiKeyModels and allow Pi and billable API requests. Nothing was changed.";
pub(crate) const PREVIEW_ZH: &str = "加上 --actor human:<名稱> 和 --confirm 後，設定會啟用 allowApiKeyModels，允許 Pi 和按用量付費的 API 請求。未變更任何設定。";

pub(crate) fn preview_line() -> String {
    serde_json::json!({
        "command": "setup", "outcome": "preview", "applied": false, "exit": 0,
        "messageEn": PREVIEW_EN,
        "messageZh": PREVIEW_ZH
    })
    .to_string()
}

/// Resolve the parsed answer path and saved choices once. Only a confirmed
/// opt-in from a named person can grant new consent.
pub(crate) fn resolve_setup_paid(
    args: &wefton_setup_rules::front_args::SetupFrontArgs,
    data_dir: &Path,
    login_actor: Option<&str>,
    context: &GlobalContext,
) -> Result<SetupPaidAnswers, WeftonError> {
    let answers_path = args.answers_file.clone();
    let mut answers = super::n01_setup::load_answers(answers_path.as_deref())?;
    let saved = super::n01_project::saved_setup_answers(data_dir);
    let stored_on = saved
        .as_ref()
        .is_some_and(|value| value["allowApiKeyModels"] == "on");
    let requested = match &answers {
        JsonValue::Object(map) => match map.get("allowApiKeyModels") {
            Some(JsonValue::String(on)) if on == "on" => Some(true),
            Some(_) => Some(false),
            None => None,
        },
        _ => None,
    };
    let resolved_actor = login_actor.or(context.actor.as_deref());
    // A Pi answer is the paid choice. A probe filter or login list alone
    // cannot opt in. Resolve it before setup can infer a local audit actor.
    let pi_answer = requested.is_none()
        && selected_runtime(None, &answers).as_deref() == Some("pi.pi")
        && selected_runtime(args.runtime.as_deref(), &answers).as_deref() == Some("pi.pi");
    // The flag alone names pi: ask the terminal question before setup creates anything.
    // A stored Yes is only re-asked when the person explicitly claims to be one.
    let flag_pi = requested.is_none()
        && selected_runtime(args.runtime.as_deref(), &answers).as_deref() == Some("pi.pi")
        && selected_runtime(None, &answers).as_deref() != Some("pi.pi")
        && (!stored_on
            || resolved_actor.is_some_and(|actor| actor.starts_with("human:") && actor.len() > 6));
    let consent = if pi_answer && let JsonValue::Object(map) = &mut answers {
        let person = paid_person(resolved_actor, context).map_err(|_| WeftonError {
            code: ErrorCode::InvalidInput,
            message: PI_PERSON_MESSAGE.into(),
            details: [("reason".into(), JsonValue::String(PI_CONSENT_REASON.into()))].into(),
        })?;
        map.insert("allowApiKeyModels".into(), JsonValue::String("on".into()));
        args.confirm.then(|| grant(&person))
    } else if flag_pi && let JsonValue::Object(map) = &mut answers {
        let agent = context.actor.as_deref().filter(|c| c.starts_with("agent:"));
        let worker = context.data_source == "worker-cli";
        match ask_pi_terminal(agent.or(resolved_actor), worker) {
            Some(true) => {
                store_consent_answer(data_dir, true)?;
                map.insert("allowApiKeyModels".into(), JsonValue::String("on".into()));
                Some(grant_terminal())
            }
            // A stored Yes taken back at the terminal: the off commits below.
            Some(false) if stored_on => {
                map.insert("allowApiKeyModels".into(), JsonValue::String("off".into()));
                None
            }
            Some(false) => return Err(pi_refusal()),
            None => None,
        }
    } else {
        resolve_setup_consent(args.confirm, stored_on, requested, resolved_actor, context).map_err(
            |ConsentDenied| denied_error(answers_path.as_deref(), data_dir, &context.data_source),
        )?
    };
    Ok(SetupPaidAnswers {
        answers_path,
        answers,
        saved,
        consent,
    })
}

fn selected_runtime(runtime: Option<&str>, answers: &JsonValue) -> Option<String> {
    if let Some(runtime) = runtime {
        return Some(wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime));
    }
    match answers {
        JsonValue::Object(map) => match map.get("runtime") {
            Some(JsonValue::String(runtime)) => {
                Some(wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime))
            }
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn refuse_pi_selection(
    runtime: Option<&str>,
    paid: &SetupPaidAnswers,
    data_dir: &Path,
) -> Result<(), WeftonError> {
    let acting = paid.consent;
    let login_pi = matches!(&paid.answers, JsonValue::Object(map)
        if matches!(map.get("loginRuntimes"), Some(JsonValue::Array(ids))
            if ids.iter().any(|id| matches!(id, JsonValue::String(id)
                if !runtime_allowed(&wefton_contracts::runtime_list::aliases::canonical_runtime_id(id), acting)))));
    if login_pi
        || selected_runtime(runtime, &paid.answers).is_some_and(|id| !runtime_allowed(&id, acting))
    {
        return Err(pi_consent_error(data_dir));
    }
    Ok(())
}

pub(crate) fn runtime_allowed(runtime: &str, consent: Option<PaidConsent>) -> bool {
    runtime != wefton_usage::api_route::RUNTIME || consent.is_some()
}

pub(crate) fn check(
    consent: Option<PaidConsent>,
    data: &Path,
    project: Option<&str>,
) -> Result<PaidConsent, WeftonError> {
    let consent = consent.ok_or_else(|| setup_line_refusal(data))?;
    if let Some(project) = project {
        let row = super::n01_status::open_store(data, data.to_owned())?
            .get("projects", project)?
            .ok_or_else(disabled)?;
        let mut value = row.fields.get("policy");
        for field in ["limits", "routing", "allow_api_key_models"] {
            value = match value {
                Some(JsonValue::Object(fields)) => fields.get(field),
                None => None,
                _ => return Err(disabled()),
            };
        }
        match value {
            Some(JsonValue::Bool(true)) => {}
            // Says nothing: the stored setup Yes counts for the project.
            None if stored_consent(data).is_some() => {}
            None => return Err(setup_line_refusal(data)),
            // A person's off stays off, whatever setup says.
            _ => return Err(project_line_refusal(project, data)),
        }
    }
    Ok(consent)
}

pub(crate) fn require(
    consent: Option<PaidConsent>,
    data: &Path,
    project: &str,
    runtime: &str,
) -> Result<(), WeftonError> {
    if super::n01_status::runs_on_own_key(runtime) {
        check(consent, data, Some(project))?;
    }
    Ok(())
}

pub(crate) fn filter(
    consent: Option<PaidConsent>,
    ready: &mut Vec<String>,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    project: Option<&str>,
) {
    if ready
        .iter()
        .any(|id| super::n01_status::runs_on_own_key(id))
        && (consent.is_none()
            || project.is_none()
            || fs
                .bound_data_root()
                .and_then(|root| check(consent, &root, project))
                .is_err())
    {
        ready.retain(|id| !super::n01_status::runs_on_own_key(id));
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn context(actor: Option<&str>) -> GlobalContext {
        GlobalContext {
            data_dir: PathBuf::from("/nonexistent-test-data-dir"),
            data_source: "flag".to_owned(),
            actor: actor.map(str::to_owned),
            project: None,
            json_output: false,
            platform: "linux".to_owned(),
        }
    }

    #[test]
    fn a_stored_yes_admits_with_no_person_involved() {
        let context = context(None);
        let consent = resolve_setup_consent(true, true, None, None, &context).unwrap();
        assert!(consent.is_some());
        assert!(stored_consent(Path::new("/nonexistent-test-data-dir")).is_none());
    }

    #[test]
    fn a_stored_no_without_a_new_answer_leaves_no_consent() {
        let context = context(Some("human:owner"));
        let consent =
            resolve_setup_consent(true, false, None, Some("human:owner"), &context).unwrap();
        assert!(consent.is_none());
    }

    #[test]
    fn no_to_yes_needs_a_named_person_on_the_host() {
        let open = context(None);
        assert!(resolve_setup_consent(true, false, Some(true), None, &open).is_err());
        assert!(resolve_setup_consent(true, false, Some(true), Some("agent:lead"), &open).is_err());
        assert!(resolve_setup_consent(true, false, Some(true), Some("human:"), &open).is_err());
        assert_eq!(
            resolve_setup_consent(false, false, Some(true), Some("human:owner"), &open),
            Ok(None)
        );
        let consent =
            resolve_setup_consent(true, false, Some(true), Some("human:owner"), &open).unwrap();
        assert!(consent.is_some());
        // A bound agent is never the person, whatever the flag claims.
        let bound = context(Some("agent:lead"));
        assert!(
            resolve_setup_consent(true, false, Some(true), Some("human:owner"), &bound).is_err()
        );
    }

    #[test]
    fn yes_to_no_is_free_and_leaves_no_consent() {
        let context = context(None);
        let consent = resolve_setup_consent(true, true, Some(false), None, &context).unwrap();
        assert!(consent.is_none());
    }

    #[test]
    fn a_fresh_yes_acts_only_with_confirm() {
        let context = context(Some("human:owner"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("on.json");
        std::fs::write(&path, br#"{"allowApiKeyModels":"on"}"#).unwrap();
        let mut args = wefton_setup::n01_setup_args::parse_setup_args(&[])
            .unwrap()
            .0;
        args.answers_file = Some(path);
        let preview = resolve_setup_paid(&args, dir.path(), None, &context).unwrap();
        assert!(preview.consent.is_none() && preview.preview());
        args.confirm = true;
        assert!(
            resolve_setup_paid(&args, dir.path(), None, &context)
                .unwrap()
                .consent
                .is_some()
        );
    }

    fn setup_selected_runtime(
        argv: &[String],
        answers: &JsonValue,
    ) -> Result<Option<String>, WeftonError> {
        let args = wefton_setup::n01_setup_args::parse_setup_args(argv)?.0;
        Ok(selected_runtime(args.runtime.as_deref(), answers))
    }

    #[test]
    fn the_answers_file_takes_one_value() {
        let argv = |words: &[&str]| {
            words
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>()
        };
        assert!(setup_answers_path(&argv(&["--answers-file", "a.json"])).is_ok());
        assert!(setup_answers_path(&argv(&["--answers-file=a.json"])).is_ok());
        assert!(setup_answers_path(&argv(&[])).unwrap().is_none());
        let error = setup_answers_path(&argv(&[
            "--answers-file",
            "a.json",
            "--answers-file",
            "b.json",
        ]))
        .unwrap_err();
        assert!(
            error.message.contains("takes one value"),
            "{}",
            error.message
        );
        let error = setup_answers_path(&argv(&["--answers-file=a.json", "--answers-file=b.json"]))
            .unwrap_err();
        assert!(
            error.message.contains("takes one value"),
            "{}",
            error.message
        );
        assert!(setup_answers_path(&argv(&["--answers-file", ""])).is_err());
        assert!(setup_answers_path(&argv(&["--answers-file"])).is_err());
    }

    #[test]
    fn the_selected_runtime_comes_from_flag_or_answers() {
        let argv = |words: &[&str]| {
            words
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>()
        };
        let answers = |runtime: Option<&str>| match runtime {
            Some(runtime) => JsonValue::Object(
                [("runtime".to_owned(), JsonValue::String(runtime.to_owned()))].into(),
            ),
            None => JsonValue::Object(Default::default()),
        };
        // The flag wins over the file.
        assert_eq!(
            setup_selected_runtime(
                &argv(&["--runtime", "pi.pi"]),
                &answers(Some("openai.codex"))
            )
            .unwrap()
            .as_deref(),
            Some("pi.pi")
        );
        // The file is the fallback.
        assert_eq!(
            setup_selected_runtime(&argv(&["--confirm"]), &answers(Some("pi.pi")))
                .unwrap()
                .as_deref(),
            Some("pi.pi")
        );
        assert!(
            setup_selected_runtime(&argv(&["--confirm"]), &answers(None))
                .unwrap()
                .is_none()
        );
        // Naming it twice is refused.
        let error = setup_selected_runtime(
            &argv(&["--runtime", "openai.codex", "--runtime=pi.pi"]),
            &answers(None),
        )
        .unwrap_err();
        assert!(
            error.message.contains("takes one value"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_pi_selection_without_consent_is_refused() {
        let context = context(Some("human:owner"));
        let paid = |consent| SetupPaidAnswers {
            answers_path: None,
            answers: JsonValue::Object(Default::default()),
            saved: None,
            consent,
        };
        let some = resolve_setup_consent(true, true, None, None, &context).unwrap();
        let data = Path::new("/nonexistent-test-data-dir");
        let error = refuse_pi_selection(Some("pi.pi"), &paid(None), data).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(PI_CONSENT_REASON.to_owned()))
        );
        assert!(refuse_pi_selection(Some("pi.pi"), &paid(some), data).is_ok());
        assert!(refuse_pi_selection(Some("openai.codex"), &paid(None), data).is_ok());
    }

    #[test]
    fn pi_needs_consent_and_nothing_else_does() {
        assert!(runtime_allowed("openai.codex", None));
        assert!(!runtime_allowed("pi.pi", None));
        let context = context(None);
        let consent = resolve_setup_consent(true, true, None, None, &context).unwrap();
        assert!(runtime_allowed("pi.pi", consent));
    }

    #[test]
    fn pisetup_r3_undecodable_record_refuses_the_yes_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("context.json");
        std::fs::write(&path, b"{oops").unwrap();
        let before = std::fs::read(&path).unwrap();
        let error = store_consent_answer(dir.path(), true).unwrap_err();
        assert!(
            error.message.contains(&path.display().to_string()),
            "{}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("setup_file_invalid".to_owned()))
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // A really-absent file still counts as absent: the first Yes writes.
        let fresh = tempfile::tempdir().unwrap();
        store_consent_answer(fresh.path(), true).unwrap();
        let stored = std::fs::read_to_string(fresh.path().join("context.json")).unwrap();
        assert!(stored.contains("\"allowApiKeyModels\":\"on\""), "{stored}");
    }

    #[cfg(unix)]
    #[test]
    fn pisetup_r4_non_utf8_folder_prints_no_command_but_the_rename_sentence() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().unwrap();
        let weird = dir.path().join(std::ffi::OsStr::from_bytes(b"wefton-\xff"));
        assert_eq!(setup_pi_line(&weird), RENAME_DATA_DIR);
    }

    #[test]
    fn pisetup_r4_folder_holding_a_line_break_prints_no_command() {
        assert_eq!(
            setup_pi_line(Path::new("/tmp/wefton-\nsetup")),
            RENAME_DATA_DIR
        );
    }

    #[test]
    fn consent_advice_never_asks_the_person_to_execute_prose() {
        let data = Path::new("folder\n");
        for error in [
            setup_line_refusal(data),
            project_line_refusal("p", data),
            pi_consent_error(data),
            denied_error(None, data, "flag"),
        ] {
            assert!(error.message.contains(RENAME_DATA_DIR));
            assert!(error.message.contains(RENAME_DATA_DIR_ZH));
            assert!(!error.message.contains('`'), "{}", error.message);
        }
    }
}
