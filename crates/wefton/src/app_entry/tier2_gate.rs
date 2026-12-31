//! How many model turns one `library index` run may send, and the shared gate
//! each of them passes. The person is told the numbers before the first send.

use super::*;
use std::io::Write as _;
use std::sync::Mutex;
use wefton_feature_ports::commands::GlobalContext;
use wefton_library::tier2::TIER2_STOP;

/// Model turns one run sends by itself when the project sets no limit.
pub const DEFAULT_MODEL_TURNS_PER_RUN: u64 = 20;

/// Who runs the index, and what they allowed.
#[derive(Clone, Debug)]
pub struct SendPolicy {
    pub context: GlobalContext,
    pub library: String,
    pub project: Option<String>,
    pub actor: String,
    /// `--max-model-turns`. It lowers the limit of a run; it never raises it.
    pub requested: Option<u64>,
}

impl SendPolicy {
    /// No project, the default limit.
    #[must_use]
    pub fn unattended(data_dir: &Path, library: &str) -> Self {
        Self {
            context: GlobalContext {
                data_dir: data_dir.to_path_buf(),
                data_source: "flag".into(),
                actor: None,
                project: None,
                json_output: true,
                platform: std::env::consts::OS.into(),
            },
            library: library.into(),
            project: None,
            actor: "human:operator".into(),
            requested: None,
        }
    }

    pub(super) fn cap(&self, stored_limit: Option<u64>) -> u64 {
        let limit = stored_limit.unwrap_or(DEFAULT_MODEL_TURNS_PER_RUN);
        match self.requested {
            Some(asked) => asked.min(limit),
            None => limit,
        }
    }
}

#[derive(Debug, Default)]
struct Run {
    pages: u64,
    cap: Option<u64>,
    sent: u64,
    stopped: Option<String>,
}

/// The numbers and the latch of one run.
#[derive(Debug, Default)]
pub(super) struct Meter(Mutex<Run>);

fn stop(reason: &str) -> WeftonError {
    let mut error = tier2_error(
        ErrorCode::Conflict,
        reason,
        "no more model turns in this run",
        "本次不再送出模型輪次",
    );
    error
        .details
        .insert(TIER2_STOP.into(), JsonValue::String(reason.into()));
    error
}

impl Meter {
    fn run(&self) -> std::sync::MutexGuard<'_, Run> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Latch: after the first stop nothing is admitted again.
    pub(super) fn stop(&self, reason: &str) -> WeftonError {
        let mut run = self.run();
        stop(run.stopped.get_or_insert_with(|| reason.to_owned()))
    }

    /// `Err` when this run may not send another turn.
    pub(super) fn check(&self, policy: &SendPolicy) -> Result<(), WeftonError> {
        let (stopped, full) = {
            let run = self.run();
            (
                run.stopped.clone(),
                run.sent >= run.cap.unwrap_or_else(|| policy.cap(None)),
            )
        };
        match stopped {
            Some(reason) => Err(stop(&reason)),
            None if full => Err(self.stop("tier2_cap_reached")),
            None => Ok(()),
        }
    }

    pub(super) fn count(&self) {
        self.run().sent += 1;
    }

    pub(super) fn plan(&self, policy: &SendPolicy, pages: usize, stored_limit: Option<u64>) {
        let cap = policy.cap(stored_limit);
        let pages = pages as u64;
        let shortened = policy.requested.filter(|asked| *asked > cap);
        let at_most = pages.saturating_mul(2).min(cap);
        {
            let mut run = self.run();
            run.pages = pages;
            run.cap = Some(cap);
        }
        let _ = writeln!(
            wefton_foundation::redact::RedactingWriter::new(std::io::stderr()),
            "{}",
            announcement(pages, at_most, cap)
        );
        if let Some(asked) = shortened {
            let how = raise_limit(policy, asked.min(1000));
            let _ = writeln!(
                wefton_foundation::redact::RedactingWriter::new(std::io::stderr()),
                "Asked for {asked} turns; the stored limit {cap} holds. To raise it: {how} / 要求 {asked} 個輪次，但以已設定的上限 {cap} 為準。要提高上限：{how}"
            );
        }
    }

    /// The numbers for the command's JSON. `waiting` is the number of pages
    /// still unread.
    pub(super) fn report(&self, policy: &SendPolicy, waiting: u64) -> Option<serde_json::Value> {
        let run = self.run();
        let cap = run.cap?;
        let mut out = serde_json::json!({
            "pages_needing_model": run.pages,
            "max_turns": run.pages.saturating_mul(2).min(cap),
            "turn_limit": cap,
            "turns_sent": run.sent,
            "pages_waiting": waiting,
        });
        if let Some(reason) = &run.stopped {
            out["stopped"] = reason.clone().into();
        }
        if run.stopped.as_deref() == Some("tier2_cap_reached") {
            let more = run.sent + waiting.saturating_mul(2).max(1);
            let how = raise_limit(policy, more.min(1000));
            let note = format!(
                "The limit of this run is reached; {waiting} page(s) wait. To allow more, raise the limit and index again: {how} / 本次上限已到，尚有 {waiting} 頁待判讀。要放寬，請提高上限後重新建立索引：{how}"
            );
            if policy.project.is_some() {
                out["allow_more_command"] = how.into();
            }
            out["message"] = note.into();
        }
        Some(out)
    }
}

/// How the stored limit of this library is raised to `turns`: the project's
/// limit by its command (which is audited); a library without a project has
/// only the machine-wide setting.
fn raise_limit(policy: &SendPolicy, turns: u64) -> String {
    let data = policy.context.data_dir.display().to_string();
    match &policy.project {
        Some(project) => {
            wefton_foundation::next_command::PrintedCommand::wefton(&["project", "limits", "set"])
                .arg(format!("library.model_turns_per_run={turns}"))
                .flag("project", project)
                .flag("data-dir", &data)
                .to_string()
        }
        None => format!("set tier2.model_turns_per_run to {turns} in \"{data}/config/find.json\""),
    }
}

/// The stderr line `plan` prints: the numbers before the first send, in
/// both languages.
fn announcement(pages: u64, at_most: u64, cap: u64) -> String {
    format!(
        "{pages} page(s) need a model: at most {at_most} model turn(s) in this run (limit {cap}). / {pages} 頁需要模型判讀：本次最多 {at_most} 個模型輪次（上限 {cap}）。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> SendPolicy {
        SendPolicy::unattended(Path::new("data"), "lib")
    }

    #[test]
    fn the_default_holds_when_nothing_is_stored_or_asked() {
        assert_eq!(policy().cap(None), DEFAULT_MODEL_TURNS_PER_RUN);
        assert_eq!(policy().cap(None), 20);
    }

    #[test]
    fn a_stored_limit_wins_over_the_default() {
        assert_eq!(policy().cap(Some(1)), 1);
    }

    #[test]
    fn asking_never_raises_the_stored_limit() {
        let mut asked = policy();
        asked.requested = Some(500);
        assert_eq!(asked.cap(None), 20);
        assert_eq!(asked.cap(Some(7)), 7);
        asked.requested = Some(3);
        assert_eq!(asked.cap(Some(7)), 3, "asking for less lowers the run");
    }

    #[test]
    fn the_announcement_names_the_numbers_in_both_languages() {
        assert_eq!(
            announcement(3, 6, 20),
            "3 page(s) need a model: at most 6 model turn(s) in this run (limit 20). / 3 頁需要模型判讀：本次最多 6 個模型輪次（上限 20）。"
        );
    }
}
