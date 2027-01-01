//! Serialized control plane. The lock covers the latest audit latch, pool
//! reservations and the performance revision. No task packet contains this file.
mod events;
mod idle;
pub(crate) mod ledger;
mod report;
mod runtime;
mod status;

pub(crate) const MODE_NOTICE: &str = "In every mode this release only analyzes reviews and offers advice. It saves your mode for a future release. / 本版在所有模式下都只分析審查結果並提供建議，所選模式會保留至後續版本。";

use crate::n01_commands::review_support::{Flags, usage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};
use wefton_agents::selfopt::{
    machine::{Route, Scope, Trial, bucket},
    policy::{Arm, Policy, Pool, Presentation},
    stats::{Row, wilson},
    trigger::{Action, Audit, Review},
};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::{
    core_error::{ErrorCode, WeftonError},
    sha256_hex,
};

type Result<T> = std::result::Result<T, WeftonError>;
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn default_mode_name() -> &'static str {
    idle::Mode::default().name()
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn acting_mode_name(context: &GlobalContext, project: &str) -> &'static str {
    idle::mode(context, project).expect("optimizer mode").name()
}

fn invalid() -> WeftonError {
    usage("Check the optimizer options and settings. / 請檢查最佳化選項與設定。")
}
fn unavailable<T>(_: T) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "Optimizer evidence unavailable. / 無法取得最佳化證據。".into(),
        details: Default::default(),
    }
}
fn scrub_input(value: &mut Value) {
    match value {
        Value::String(text) => {
            *text = wefton_foundation::redact::scrub_secrets(
                text,
                &wefton_foundation::redact::held_value_registry(),
            )
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_input),
        Value::Object(items) => items.values_mut().for_each(scrub_input),
        _ => {}
    }
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn digest(v: &impl Serialize) -> String {
    sha256_hex(&serde_json::to_vec(v).expect("serializable input"))
}

#[derive(Default, Serialize, Deserialize)]
struct Database {
    scopes: BTreeMap<String, State>,
    pools: BTreeMap<String, Pool>,
}
#[derive(Serialize, Deserialize)]
struct State {
    epoch: std::time::SystemTime,
    #[serde(default)]
    ledger_position: Option<(String, u64)>,
    policy: Policy,
    scope: Scope,
    stopped: bool,
    spec: bool,
    pending: Option<String>,
    review_due: Option<Due>,

    receipts: Vec<Value>,
    assignments: BTreeMap<String, Assignment>,
    verification: BTreeMap<usize, Vec<Task>>,
}
#[derive(Serialize, Deserialize)]
struct Due {
    id: String,
    pass: bool,
    blocking: Vec<String>,
    route: Route,
    ordinal: u64,
}
#[derive(Clone, Serialize, Deserialize)]
struct Assignment {
    seal: String,
    arm: Arm,
    text: String,
    route: Route,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    text: String,
    version: String,
    #[serde(default)]
    manifest: Value,
}
struct Control {
    _lock: File,
    path: PathBuf,
    db: Database,
    key: String,
    project: String,
}
impl Control {
    fn open(root: &Path, project: &str, spec: bool) -> Result<Self> {
        Self::open_inner(root, project, spec, true)
    }

    fn open_inner(root: &Path, project: &str, spec: bool, wait: bool) -> Result<Self> {
        #[cfg(not(unix))]
        let _ = wait;
        let path = root.join("optimizer.json");
        let mut options = File::options();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let lock = options
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("optimizer.lock"))
            .map_err(unavailable)?;
        #[cfg(unix)]
        if wait {
            lock.lock().map_err(unavailable)?;
        } else {
            lock.try_lock().map_err(unavailable)?;
        }
        let db = match File::open(&path) {
            Ok(file) => serde_json::from_reader(file).map_err(unavailable)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Database::default(),
            Err(e) => return Err(unavailable(e)),
        };
        let mut c = Self {
            _lock: lock,
            path,
            db,
            key: digest(&(project, spec)),
            project: project.into(),
        };
        if let Some(s) = c.db.scopes.get_mut(&c.key)
            && let Some(phase) = s.pending.take()
        {
            // An interrupted paid turn retains its entire reservation. A
            // missing arm must never leave the surviving rows eligible.
            if phase == "pair" && s.scope.busy() {
                s.scope.end("UNVERIFIED", "missing_receipt", now())
            } else if phase == "proposal" {
                s.scope.note("UNVERIFIED", "missing_receipt", now());
                s.scope.window = Default::default();
            } else if phase == "verification" {
                s.scope
                    .note("VERIFICATION", "rollback_verification_failed", now());
            } else if s.review_due.is_none() {
                // A pending audit carries its verdict in review_due, which the
                // replay below restores; that is not an interruption.
                s.scope.note("INTERRUPTED", "missing_receipt", now());
            }
            c.save()?;
        }
        if let Some(s) = c.db.scopes.get_mut(&c.key)
            && let Some(due) = s.review_due.take()
        {
            // The verdict committed before audit dispatch. Recover it exactly
            // once without replaying a paid turn or assuming audit agreement.
            if s.scope.seen.insert(due.id.clone()) {
                s.scope.window.add(&due.id, due.pass, &due.blocking);
                s.scope.monitor.ordinal = due.ordinal;
                let audit = if due.pass && due.ordinal.is_multiple_of(5) {
                    Audit::Pending
                } else {
                    Audit::Skipped
                };
                s.scope.monitor.record(Review {
                    pass: due.pass,
                    blocking: due.blocking.len(),
                    audit,
                });
                s.scope.production(&due.route, due.pass, now());
            }
            c.save()?;
        }
        Ok(c)
    }
    fn state(&self) -> &State {
        &self.db.scopes[&self.key]
    }
    fn edit(&mut self) -> &mut State {
        self.db.scopes.get_mut(&self.key).unwrap()
    }
    fn save(&self) -> Result<()> {
        let dir = self.path.parent().ok_or_else(invalid)?;
        let mut f = tempfile::NamedTempFile::new_in(dir).map_err(unavailable)?;
        serde_json::to_writer(&mut f, &self.db).map_err(unavailable)?;
        f.as_file().sync_all().map_err(unavailable)?;
        f.persist(&self.path).map_err(unavailable)?;
        #[cfg(unix)]
        File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(unavailable)?;
        Ok(())
    }
    fn sibling(&self) -> Option<&State> {
        self.db
            .scopes
            .get(&digest(&(&self.project, !self.state().spec)))
    }
    fn configure(&mut self, mut policy: Policy, spec: bool) -> Result<()> {
        if !policy.valid() {
            return Err(invalid());
        }
        let old = self.db.scopes.get(&self.key);
        if policy.audit.is_none() {
            policy.audit = old
                .and_then(|s| s.policy.audit.clone())
                .or_else(|| policy.auditor(&[]).map(|a| a.model.clone()));
        }
        if policy.audit.is_some() && policy.auditor(&[]).is_none() {
            return Err(invalid());
        }
        // Normal work in either unit must never borrow the other unit's
        // dedicated auditor, even while that unit is paused.
        if let Some(other) = self.db.scopes.get(&digest(&(&self.project, !spec))) {
            let normal = |p: &Policy, seat: &str| {
                [
                    &p.baseline.model,
                    &p.reviewer,
                    &p.researcher,
                    &p.dispatcher,
                    &p.stronger,
                ]
                .into_iter()
                .any(|m| m == seat)
            };
            if other
                .policy
                .audit
                .as_ref()
                .is_some_and(|a| normal(&policy, a))
                || policy.audit.as_ref().is_some_and(|a| {
                    normal(&other.policy, a) || other.scope.trials.iter().any(|t| &t.b.model == a)
                })
            {
                return Err(invalid());
            }
        }
        if let Some(old) = old
            && digest(&policy) == digest(&old.policy)
        {
            return Ok(());
        }
        // Safety is a separate epoch. A human reducing limits alone does
        // not invalidate measurements or re-arm an existing rollback guard.
        if let Some(old) = old {
            let mut limited = old.policy.clone();
            if policy.max_tokens <= limited.max_tokens
                && policy.limits.len() == limited.limits.len()
                && policy
                    .limits
                    .iter()
                    .all(|(pool, value)| limited.limits.get(pool).is_some_and(|v| value <= v))
            {
                limited.limits = policy.limits.clone();
                limited.max_tokens = policy.max_tokens;
                if digest(&limited) == digest(&policy) {
                    let state = self.edit();
                    state.policy = policy;
                    state.scope.note("SAFETY-TIGHTEN", "human", now());
                    return Ok(());
                }
            }
        }
        let mut scope = Scope::default();
        if let Some(mut previous) = self.db.scopes.remove(&self.key) {
            if previous.scope.busy() {
                previous.scope.end("UNVERIFIED", "epoch_changed", now())
            }
            previous.assignments.clear();
            previous.verification.clear();
            scope.history = previous.scope.history;
            scope.seen = previous.scope.seen;
            scope.monitor.frozen = previous.scope.monitor.frozen;
            scope.monitor.blocked = previous.scope.monitor.blocked;
            self.db.scopes.insert(
                self.key.clone(),
                State {
                    epoch: std::time::SystemTime::now(),
                    ledger_position: None,
                    policy,
                    scope,
                    ..previous
                },
            );
        } else {
            self.db.scopes.insert(
                self.key.clone(),
                State {
                    epoch: std::time::SystemTime::now(),
                    ledger_position: None,
                    policy,
                    scope,
                    spec,
                    stopped: false,
                    pending: None,
                    review_due: None,
                    receipts: vec![],
                    assignments: BTreeMap::new(),
                    verification: BTreeMap::new(),
                },
            );
        }
        self.edit().scope.note("CONFIGURED", "human", now());
        Ok(())
    }
}

pub(crate) fn command(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    let spec = wefton_feature_ports::commands::flags::OPTIMIZE;
    let report_spec = wefton_feature_ports::commands::flags::OPTIMIZE_REPORT;
    let mut flags = Flags::parse_with(
        &argv[1..],
        |name| {
            wefton_feature_ports::commands::flags::find(spec, name)
                .or_else(|| wefton_feature_ports::commands::flags::find(report_spec, name))
                .map(|flag| flag.value.is_some())
        },
        |name| {
            wefton_feature_ports::commands::flags::find(spec, name)
                .or_else(|| wefton_feature_ports::commands::flags::find(report_spec, name))
                .is_some_and(|flag| flag.repeatable)
        },
    )
    .map_err(|_| invalid())?;
    flags.translate_paths(spec)?;
    if ["actor", "project", "file", "unit"]
        .iter()
        .any(|name| flags.all(name).len() > 1)
    {
        return Err(invalid());
    }
    let [operation] = flags.words.as_slice() else {
        return Err(invalid());
    };
    if operation == "report" {
        flags.refuse_unlisted(report_spec)?;
        return report::command(&flags, context, out);
    }
    flags.refuse_unlisted(spec).map_err(|_| invalid())?;
    if flags.value("file").is_some() && !matches!(operation.as_str(), "configure" | "run") {
        return Err(usage(
            "--file is for wefton optimize configure / --file 僅適用於 wefton optimize configure",
        ));
    }
    if operation == "run" && !runtime::available() {
        return Err(usage(
            "Paired tests are not active yet, so `optimize run` has nothing to do. `wefton optimize status` shows the advice. / 成對測試尚未啟用，`optimize run` 目前無法執行。請用 `wefton optimize status` 查看建議。",
        ));
    }
    let project = flags.project_required(context)?;
    if operation == "stats" {
        return report::second_looks(
            context,
            &project,
            flags.has("json") || context.json_output,
            out,
        );
    }
    let spec = match flags.value("unit").unwrap_or("code") {
        "spec" => true,
        "code" => false,
        _ => return Err(invalid()),
    };
    // Optimization is controlled by the top authority: a person, or the
    // agent that holds this project's live lease. Reversible: configure
    // again to change it.
    if operation != "status" {
        let actor = flags.actor(context)?;
        let holder =
            crate::red_list_command::controlling_leader_ids(&context.data_dir, Some(&project))
                .into_iter()
                .next();
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: &actor,
            leader_id: holder.as_deref(),
        }) {
            return Err(wefton_policy_rules::lead::leader_required(
                "optimization",
                Some(&project),
                holder.as_deref(),
            ));
        }
    }
    let read = || {
        let bytes = std::fs::read(flags.value("file").ok_or_else(invalid)?).map_err(unavailable)?;
        let mut value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        scrub_input(&mut value);
        Ok::<_, WeftonError>(value)
    };
    let mode = idle::mode(context, &project)?;
    let machine = flags.has("json") || context.json_output;
    let mut c = Control::open(&context.data_dir, &project, spec)?;
    if operation == "configure" {
        let position = ledger::stats(&context.data_dir, &project)?.map(|stats| {
            let (generation, position) = stats.position();
            (generation.to_owned(), position)
        });
        c.configure(
            serde_json::from_value(read()?).map_err(|_| invalid())?,
            spec,
        )?;
        c.edit().ledger_position = position;
        c.save()?;
    } else if !c.db.scopes.contains_key(&c.key) {
        if operation != "status" {
            return Err(invalid());
        }
        idle::status(&context.data_dir, &project, spec, mode, machine, out)?;
        return Ok(ExitCode::Success);
    } else {
        match operation.as_str() {
            "status" => {}
            "stop" | "resume" | "release" => {
                let s = c.edit();
                match operation.as_str() {
                    "release" => {
                        s.scope.monitor.frozen = false;
                        s.scope.monitor.blocked = false;
                    }
                    op => s.stopped = op == "stop",
                }
                s.scope.note(&operation.to_uppercase(), "human", now());
                c.save()?;
            }
            "run" => {
                let task: Task = serde_json::from_value(read()?).map_err(|_| invalid())?;
                if task.id.is_empty() || task.text.is_empty() || task.version.is_empty() {
                    return Err(invalid());
                }
                c.run(task)?;
            }
            _ => return Err(invalid()),
        }
    }
    c.display(mode, machine, out)?;
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod tests;
