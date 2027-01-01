//! Optional CLI advice. Only the outer command can publish a hint. The
//! handlers report outcomes directly, never by matching text in a reply.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::{core_error::JsonValue, next_command::PrintedCommand, sha256_hex};
use wefton_state_ports::store::StorePort;

#[derive(Default)]
struct Answer {
    printed: bool,
    offer: Option<String>,
}

thread_local! {
    static ANSWER: RefCell<Option<Answer>> = const { RefCell::new(None) };
}

pub(crate) fn printed() {
    ANSWER.with_borrow_mut(|slot| {
        if let Some(answer) = slot {
            answer.printed = true;
        }
    });
}

fn offer(command: PrintedCommand) {
    if wefton_cli::cli_batch::in_batch() {
        return;
    }
    ANSWER.with_borrow_mut(|slot| {
        if let Some(answer) = slot {
            answer.offer = Some(if cfg!(windows) {
                command.to_powershell()
            } else {
                command.to_sh()
            });
        }
    });
}

pub(crate) fn held(project: Option<&str>) {
    offer(PrintedCommand::wefton(&["agent", "list"]).opt_flag("project", project));
}

pub(crate) fn interrupted() {
    // This page distinguishes automatic retries from paused seats.
    offer(PrintedCommand::wefton(&["guide", "resume"]));
}

pub(crate) fn missed(root: &Path, project: &str, query: &str) {
    if !ANSWER.with_borrow(|s| s.is_some()) || wefton_cli::cli_batch::in_batch() {
        return;
    }
    let Ok(pin) = wefton_storage::st_must_exist::pin_data_dir(root) else {
        return;
    };
    let store = crate::context_defaults::read_only_store(&pin, root.to_owned());
    if wefton_library::query::has_library(&store, Some(project)) {
        let words = if query.is_empty()
            || query.starts_with('-')
            || query.len() > 120
            || query.contains(char::is_control)
        {
            "release approval rules"
        } else {
            query
        };
        offer(
            PrintedCommand::wefton(&["library", "find"])
                .arg(words)
                .flag("limit", "2")
                .flag("project", project),
        );
    }
}

pub struct Invocation {
    root: PathBuf,
    actor: String,
    project: String,
    batch: bool,
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if arg == name {
            args.get(i + 1).map(String::as_str)
        } else {
            arg.strip_prefix(name)?.strip_prefix('=')
        }
    })
}

impl Invocation {
    pub fn begin(args: &[String], context: &GlobalContext) -> Option<Self> {
        let word = args.first()?.as_str();
        if context.json_output
            || matches!(
                word,
                "guide"
                    | "help"
                    | "mcp"
                    | "setup"
                    | "update"
                    | "uninstall"
                    | "status"
                    | "doctor"
                    | "login"
            )
            || args.iter().any(|s| {
                matches!(
                    s.as_str(),
                    "--json"
                        | "--example"
                        | "--raw"
                        | "--brief-raw"
                        | "--dry-run"
                        | "--check"
                        | "--help"
                        | "-h"
                )
            })
            || wefton_cli::sandbox_role::in_sandbox()
        {
            return None;
        }
        let actor = crate::next_commands::caller_or_bound(
            flag(args, "--actor")
                .or(flag(args, "--from"))
                .or(context.actor.as_deref()),
        );
        let project = flag(args, "--project")
            .or(context.project.as_deref())
            .unwrap_or_default();
        ANSWER.with_borrow_mut(|slot| *slot = Some(Answer::default()));
        Some(Self {
            root: context.data_dir.clone(),
            actor,
            project: project.into(),
            batch: word == "batch",
        })
    }

    /// The command's own repair always wins. Only offer another seat
    /// for an actual admission hold, never for arbitrary output text.
    pub fn refusal(&self, error: &wefton_foundation::core_error::WeftonError) {
        if error.details.contains_key("next") {
            printed();
            return;
        }
        if let Some(JsonValue::String(reason)) = error.details.get("reason") {
            match reason.as_str() {
                "runtime_quota_held" | "runtime_rate_held" | "turn_quota_held" | "runtime_held"
                | "recovery_run_held" => {
                    held((!self.project.is_empty()).then_some(self.project.as_str()));
                }
                "agent_paused" | "runner_stopped" => interrupted(),
                _ => {}
            }
        }
    }

    /// Return true when this answer already has a next step. Existing
    /// repair commands always take priority over optional discovery.
    pub fn finish(self, success: bool, data_source: &str) -> bool {
        let mut answer = ANSWER.with_borrow_mut(Option::take).unwrap_or_default();
        if !success && answer.offer.is_none() {
            return answer.printed;
        }
        if answer.printed || self.batch {
            answer.offer = None;
        }
        let line = if self.actor.is_empty() {
            answer.offer
        } else {
            self.record(answer.offer, success && !answer.printed)
        };
        if let Some(line) = line {
            let line = crate::next_commands::command_at_data_dir(line, &self.root, data_source);
            wefton_foundation::eprintln_clean!("next: {line}");
            return true;
        }
        answer.printed
    }

    fn turn(&self) -> Option<String> {
        use wefton_foundation::core_ids::validate_id;
        let agent = self.actor.strip_prefix("agent:")?;
        validate_id(agent).ok()?;
        validate_id(&self.project).ok()?;
        let pin = wefton_storage::st_must_exist::pin_data_dir(&self.root).ok()?;
        let store = crate::context_defaults::read_only_store(
            &pin,
            self.root.join("projects").join(&self.project),
        );
        let row = store.get("agents", agent).ok()??;
        let JsonValue::Object(turn) = row.fields.get("currentTurn")? else {
            return None;
        };
        let JsonValue::String(id) = turn.get("turnId")? else {
            return None;
        };
        Some(id.clone())
    }

    // A bounded advisory cache in the installation's transient lock
    // directory. No task, command, argument or output is persisted. Reserve
    // the hint before printing. A failed reservation drops only the hint.
    fn record(&self, offer: Option<String>, can_suggest: bool) -> Option<String> {
        use wefton_state_ports::store::{LockOptions, default_lock_options};
        let fs = crate::context_command::boundary_for(&self.root).ok()?;
        fs.stat(Path::new("locks")).ok()??;
        let turn = self.turn();
        let actor = sha256_hex(format!("{}\0{}", self.project, self.actor).as_bytes());
        let _lock = wefton_storage::st_store::acquire_file_lock(
            &self.root.join("locks/guide-hints.lock"),
            &LockOptions {
                timeout: std::time::Duration::from_millis(100),
                ..default_lock_options()
            },
        )
        .ok()?;
        let path = Path::new("locks/guide-hints.json");
        let existing = fs.stat(path).ok()?;
        let mut file = match existing {
            Some(id) => Some(fs.acquire_owned(path, &id, "guide-hints").ok()?),
            None => None,
        };
        let bytes = match &file {
            Some(f) => f.read_bounded(8192).ok()?,
            None => Vec::new(),
        };
        let mut cache = if bytes.is_empty() {
            History::default()
        } else {
            serde_json::from_slice::<History>(&bytes).ok()?
        };
        let result = cache.observe(actor, turn.as_deref(), self.batch, can_suggest, offer);
        let next = serde_json::to_vec(&cache).ok()?;
        if next.len() > 8192 {
            return None;
        }
        if bytes != next {
            if let Some(f) = &mut file {
                f.write(&next, 0o600).ok()?;
            } else {
                fs.create_file(path, &next, 0o600).ok()?;
            }
        }
        result
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    last: String,
    consecutive: u8,
    shown: Vec<String>,
}

impl History {
    fn observe(
        &mut self,
        actor: String,
        turn: Option<&str>,
        batch: bool,
        can_suggest: bool,
        offer: Option<String>,
    ) -> Option<String> {
        if self.last != actor || batch {
            self.consecutive = 0;
            self.last = actor;
        }
        if batch {
            return None;
        }
        self.consecutive = self.consecutive.saturating_add(1).min(4);
        // Teach how to prepare a batch without choosing a file for execution.
        const BATCH_GUIDE: &str = "wefton batch --help";
        let line = offer
            .or_else(|| (can_suggest && self.consecutive == 3).then(|| BATCH_GUIDE.to_owned()))?;
        // Outside a recorded turn, suppress the same suggestion on repeated
        // status reads. A batch suggestion already occurs once per streak.
        if turn.is_some() || line != BATCH_GUIDE {
            let key = sha256_hex(format!("{}\0{}", self.last, turn.unwrap_or(&line)).as_bytes());
            if self.shown.contains(&key) {
                return None;
            }
            self.shown.truncate(63);
            self.shown.insert(0, key);
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_hint_prefers_an_existing_repair_and_distinguishes_a_hold() {
        let call = Invocation {
            root: PathBuf::new(),
            actor: String::new(),
            project: "demo".into(),
            batch: false,
        };
        let mut error = wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: "ignored".into(),
            details: [(
                "reason".into(),
                JsonValue::String("runtime_quota_held".into()),
            )]
            .into(),
        };
        let observe = |error: &_| {
            ANSWER.with_borrow_mut(|slot| *slot = Some(Answer::default()));
            call.refusal(error);
            ANSWER.with_borrow_mut(Option::take).unwrap()
        };
        assert_eq!(
            observe(&error).offer.as_deref(),
            Some("wefton agent list --project demo")
        );
        error
            .details
            .insert("reason".into(), JsonValue::String("agent_paused".into()));
        assert_eq!(
            observe(&error).offer.as_deref(),
            Some("wefton guide resume")
        );
        error.details.insert(
            "next".into(),
            JsonValue::String("wefton agent resume sam".into()),
        );
        let answer = observe(&error);
        assert!(answer.printed && answer.offer.is_none());
    }

    #[test]
    fn guide_hint_once_per_turn_even_across_actors() {
        let mut history = History::default();
        let mut read = |actor: &str, turn: &str, offer: Option<&str>| {
            history.observe(
                actor.into(),
                Some(turn),
                false,
                true,
                offer.map(str::to_owned),
            )
        };
        assert_eq!(read("a", "1", None), None);
        assert_eq!(read("a", "1", None), None);
        assert_eq!(read("b", "1", None), None);
        assert_eq!(read("a", "1", None), None);
        assert_eq!(read("a", "1", None), None);
        assert!(read("a", "1", None).unwrap().contains("batch"));
        assert!(read("b", "1", Some("hold")).is_some());
        assert_eq!(read("a", "1", Some("resume")), None);
        assert!(read("a", "2", Some("resume")).is_some());
    }
}
