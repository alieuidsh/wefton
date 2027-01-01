//! A project nobody configured: the switch, and what `status` can say from
//! the first reviews the project already holds. Reading costs no tokens and
//! writes nothing.
use super::*;
use wefton_agents::selfopt::trigger::{Action, Window};
use wefton_review::review::optimizer_stats::Stats;

/// The first reviews one judgement needs.
pub(super) const NEEDED: u64 = 8;

fn action(w: &Window, spec: bool) -> Action {
    if w.n < NEEDED {
        return Action::Hold;
    }
    let low = if spec { 0.70 } else { 0.60 };
    let high = if spec { 0.90 } else { 0.85 };
    w.action(low, high, false)
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
// Only Linux reads the switch.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) enum Mode {
    #[default]
    Auto,
    Propose,
    Off,
}
impl Mode {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Propose => "propose",
            Self::Off => "off",
        }
    }
}

/// `optimize.mode` of the project's limits. On unless a person says otherwise.
#[cfg(target_os = "linux")]
pub(super) fn mode(context: &GlobalContext, project: &str) -> Result<Mode> {
    use wefton_feature_ports::projects::ProjectService as _;
    use wefton_foundation::core_error::JsonValue;
    use wefton_projects::project_store::{effective_project_limits_of, is_project_id};
    use wefton_state_ports::store::StorePort as _;
    // Read the switch from the pinned project store. The full service handles
    // records that need its migration or error handling.
    let local_limits = || {
        let root = &context.data_dir;
        wefton_host_state::core_synced_folders::assert_local_folder(root).ok()?;
        let pin = wefton_storage::st_must_exist::pin_data_dir(root).ok()?;
        if !is_project_id(project) {
            return None;
        }
        let store = wefton_storage::st_store::open_pinned_file_store(
            &pin,
            wefton_storage::st_store::FileStoreOptions {
                dir: root.clone(),
                lock_timeout: std::time::Duration::from_millis(100),
                max_cache_bytes: 0,
            },
        );
        let record = store.get("projects", project).ok()?;
        match record {
            Some(record) => effective_project_limits_of(&record).ok(),
            None => Some(JsonValue::Null),
        }
    };
    let limits = local_limits().map_or_else(
        || {
            crate::n01_session_command::with_services_no_bootstrap(
                context,
                Some(project),
                |_, handles| handles.effective_project_limits(project),
            )
        },
        Ok,
    );
    // A store that does not know the project holds no switch for it.
    let limits = match limits {
        Err(error) if error.code == ErrorCode::NotFound => return Ok(Mode::default()),
        other => other?,
    };
    let JsonValue::Object(limits) = limits else {
        return Ok(Mode::default());
    };
    let Some(JsonValue::Object(section)) = limits.get("optimize") else {
        return Ok(Mode::default());
    };
    Ok(match section.get("mode") {
        Some(JsonValue::String(value)) if value == "off" => Mode::Off,
        Some(JsonValue::String(value)) if value == "propose" => Mode::Propose,
        _ => Mode::default(),
    })
}
#[cfg(not(target_os = "linux"))]
pub(super) fn mode(_: &GlobalContext, _: &str) -> Result<Mode> {
    Ok(Mode::default())
}

/// One state of a configured project that the leader has not heard of.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) struct News {
    pub spec: bool,
    pub index: usize,
    pub state: String,
}

/// The digest of a project nobody configured: the common cause, once per cause.
pub(super) fn notices(stats: &Stats, project: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for spec in [false, true] {
        let w = stats.window(spec);
        let unit = if spec { "spec" } else { "code" };
        let details =
            wefton_foundation::next_command::PrintedCommand::wefton(&["optimize", "status"])
                .flag("project", project)
                .flag("unit", unit);
        let (cause, text, zh) = match action(&w, spec) {
            Action::Quality(class) => (
                class,
                format!("A common cause among failed first reviews: {class}."),
                format!("首次審查未通過的常見原因：{class}。"),
            ),
            Action::Gate => (
                "gate",
                    "Most failed first reviews could be caught by an automated check. Consider adding one before review. This advice is untested.".into(),
                    "多數未通過的首次審查可由自動檢查發現。可考慮在審查前加入檢查；此建議尚未經過測試。".into(),
            ),
            _ => continue,
        };
        found.push((
            format!("optimize:{project}:{unit}:{cause}"),
            format!(
                "Self-optimization: {text} Details: `{details}`. / 自主優化：{zh} 詳情：`{details}`。"
            ),
        ));
    }
    found
}

/// Tell the leader what is new.
#[cfg(target_os = "linux")]
pub(super) fn digest(
    context: &GlobalContext,
    project: &str,
    mut notes: Vec<(String, String)>,
    news: &[News],
) -> Result<()> {
    for item in news {
        let (en, zh) = status::label(&item.state);
        let unit = if item.spec { "spec" } else { "code" };
        let details =
            wefton_foundation::next_command::PrintedCommand::wefton(&["optimize", "status"])
                .flag("project", project)
                .flag("unit", unit);
        notes.push((
            format!("optimize:{project}:{unit}:{}:{}", item.index, item.state),
            format!("Self-optimization: {en}. Details: `{details}`. / 自主優化：{zh}。詳情：`{details}`。"),
        ));
    }
    if notes.is_empty() {
        return Ok(());
    }
    send(context, project, notes)
}
#[cfg(not(target_os = "linux"))]
pub(super) fn digest(
    _: &GlobalContext,
    _: &str,
    _: Vec<(String, String)>,
    _: &[News],
) -> Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn send(context: &GlobalContext, project: &str, notes: Vec<(String, String)>) -> Result<()> {
    use wefton_contracts::proto_envelope::EnvelopeInput;
    use wefton_contracts::proto_vocab::MessageType;
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    use wefton_foundation::core_error::JsonValue;
    crate::n01_session_command::with_services_no_bootstrap(
        context,
        Some(project),
        |set, handles| {
            let (state, _) = crate::n01_commands::imp::inputs_of(set)?;
            let store = state.state.project_store(project)?;
            let leader = store
                .list("agents", &|row| {
                    row.fields.get("role") == Some(&JsonValue::String("leader".into()))
                        && row.fields.get("status") != Some(&JsonValue::String("RETIRED".into()))
                })?
                .into_iter()
                .next();
            let (Some(leader), BoundService::Messages(messages)) =
                (leader, bound_service(handles, ServiceSlot::Messages)?)
            else {
                return Ok(());
            };
            for (key, text) in notes {
                wefton_feature_ports::notice_policy::send_notice(
                    messages.as_ref(),
                    store,
                    EnvelopeInput {
                        project_id: project.into(),
                        from: leader.id.clone(),
                        to: leader.id.clone(),
                        message_type: MessageType::Info,
                        body: [
                            ("text".to_owned(), JsonValue::String(text)),
                            ("kind".to_owned(), JsonValue::String("optimization".into())),
                        ]
                        .into(),
                        idempotency_key: key,
                        task_id: None,
                        thread_id: None,
                        correlation_id: None,
                        priority: None,
                        response_required: Some(false),
                        message_id: None,
                        context_policy: None,
                    },
                )?;
            }
            Ok(())
        },
    )
}

pub(super) fn switch_on(
    root: &Path,
    project: &str,
) -> wefton_foundation::next_command::PrintedCommand {
    wefton_foundation::next_command::PrintedCommand::wefton(&["settings", "set"])
        .arg("optimize.mode")
        .arg("auto")
        .flag("project", project)
        .flag("actor", "human:<name>")
        .arg("--data-dir")
        .arg_bytes(root.as_os_str())
}

pub(super) fn status(
    root: &Path,
    project: &str,
    spec: bool,
    mode: Mode,
    machine: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let w = ledger::stats(root, project)?.map_or_else(Default::default, |stats| stats.window(spec));
    let needed = NEEDED.saturating_sub(w.n);
    let action = action(&w, spec);
    if machine {
        let observed_cause = match action {
            Action::Quality(class) => Some(class),
            Action::Gate => Some("gate"),
            _ => None,
        };
        let cause = (mode != Mode::Off && action == Action::Gate).then_some("gate");
        let value = json!({"configured":false,"mode":mode.name(),"mode_notice":super::MODE_NOTICE,"unit":if spec{"spec"}else{"code"},
            "reviews":w.n,"passes":w.passes,"reviews_needed":needed,"cause":cause,
            "observed_cause":observed_cause,"paired_tests_active":false,"experiment_tokens":0});
        return writeln!(out, "{value}").map_err(unavailable);
    }
    if mode == Mode::Off {
        let switch = switch_on(root, project);
        return writeln!(
            out,
            "Optimization is off for this project. Switch it on with `{switch}`. / 此專案已關閉最佳化。開啟方式：`{switch}`。 {}", super::MODE_NOTICE
        )
        .map_err(unavailable);
    }
    let (n, passes) = (w.n, w.passes);
    if needed > 0 {
        writeln!(out, "Optimization is on. First reviews passed: {passes} of {n}; {needed} more first reviews are needed before it can judge. / 最佳化已開啟。初審通過 {passes} 件，共 {n} 件；還差 {needed} 件初審才能判斷。")
    } else {
        let failed = n - passes;
        let (en, zh) = match action {
            Action::Quality(class) => (
                format!("Most common cause of the {failed} failures: {class}."),
                format!("{failed} 件未通過的最常見原因：{class}。"),
            ),
            Action::Gate => (
                "Most failures could be caught by an automated check before review.".into(),
                "多數未通過項目可由審查前的自動檢查擋下。".into(),
            ),
            Action::Dispersed => (
                "The failures have no common cause.".into(),
                "未通過項目沒有共同原因。".into(),
            ),
            _ => (
                "No change is called for.".into(),
                "目前不需要調整。".into(),
            ),
        };
        writeln!(out, "Optimization is on. {passes} of the last {n} passed first review. {en} / 最佳化已開啟。最近 {n} 件初審通過 {passes} 件。{zh}")
    }
    .map_err(unavailable)?;
    writeln!(
        out,
        "Paired tests are not active yet. / 成對測試尚未啟用。 {}",
        super::MODE_NOTICE
    )
    .map_err(unavailable)
}
