//! What a seat is launched with, and what its maker is judged by.
//!
//! A runtime and a model are judged only when that very pair is what the
//! launch gets, or what the work was really done with. The advice for a
//! maker that is not known lives here too, so that every place that
//! leaves somebody out names only what would help.

use crate::launch_plan::{ValueSource, in_order};
use crate::models::{SpawnCatalogEntry, SpawnModelPolicy};
use wefton_contracts::runtime_list::vendor::{
    Vendor, unknown_vendor_sentence, vendor_of_runtime_model,
};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

/// The records of the turns a host has run, each with the model used.
pub const RUN_RECORDS: &str = "host-run-records";
/// Set on a row from [`as_worked`] when a recorded run decided its model.
const BY_RUN: &str = "judgedByRun";

/// The runtime and model one launch gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchPlan {
    pub runtime: String,
    pub model: Option<String>,
    pub source: Option<ValueSource>,
}

impl LaunchPlan {
    /// The maker of exactly this launch.
    pub fn vendor(&self) -> Vendor {
        vendor_of_runtime_model(&self.runtime, self.model.as_deref().unwrap_or(""))
    }

    /// Whether the model list lets this runtime run this model, spelling
    /// compared like the launch does. A runtime without a list is not ruled out.
    pub fn offered(&self, policy: &SpawnModelPolicy) -> bool {
        let Some(model) = self.model.as_deref() else {
            return true;
        };
        let key = policy_key(policy, &self.runtime);
        let mut rows = policy
            .catalog
            .iter()
            .filter(|row| row.runtime == key)
            .peekable();
        rows.peek().is_none()
            || rows.any(|row| {
                same_model_name(&row.model, model)
                    || row
                        .cli_id
                        .as_deref()
                        .is_some_and(|id| same_model_name(id, model))
            })
    }
}

fn same_model_name(left: &str, right: &str) -> bool {
    let plain = |value: &str| {
        value
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '_' | '-'))
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    plain(left) == plain(right)
}

fn policy_key<'a>(policy: &SpawnModelPolicy, runtime: &'a str) -> &'a str {
    if runtime.starts_with("unverified.")
        || policy.assignments.contains_key(runtime)
        || policy.catalog.iter().any(|row| row.runtime == runtime)
    {
        runtime
    } else {
        runtime.rsplit('.').next().unwrap_or(runtime)
    }
}

/// The one plan of a launch: the written model, then the seat's, then
/// the policy's, then the first model the list names for the runtime.
/// The last one only where the launch passes it on: `listed_on` is then
/// the system it runs on, else `None`.
pub fn plan(
    policy: Option<&SpawnModelPolicy>,
    runtime: &str,
    role: &str,
    written: Option<&str>,
    seat: Option<&str>,
    listed_on: Option<&str>,
) -> LaunchPlan {
    let key = policy.map(|policy| policy_key(policy, runtime));
    let cell = policy
        .zip(key)
        .and_then(|(policy, key)| policy.assignments.get(key)?.get(role))
        .map(|cell| cell.model.as_str());
    let listed = policy
        .zip(key)
        .zip(listed_on)
        .and_then(|((policy, key), _os)| {
            // The launch serves any catalog row, so an unnamed model
            // defaults to the first catalog row.
            policy.catalog.iter().find(|row| row.runtime == key)
        })
        .map(|row| row.model.as_str());
    let picked = in_order(written, seat, cell, listed);
    LaunchPlan {
        runtime: runtime.to_owned(),
        model: picked.map(|(model, _)| model.to_owned()),
        source: picked.map(|(_, source)| source),
    }
}

/// A reviewer suggestion must identify the maker of the command it prints.
/// A runtime's first catalog row may be opaque even when a later route
/// names its maker. Pin that route explicitly, never overriding policy.
pub fn reviewer_plan(policy: &SpawnModelPolicy, runtime: &str) -> LaunchPlan {
    let pick = |written| {
        plan(
            Some(policy),
            runtime,
            "reviewer",
            written,
            None,
            Some(wefton_contracts::acp_manifest_facts::TARGET_OS),
        )
    };
    let default = pick(None);
    if default.source != Some(ValueSource::Default) || !default.vendor().is_unknown() {
        return default;
    }
    let key = policy_key(policy, runtime);
    policy
        .catalog
        .iter()
        .filter(|row| row.runtime == key)
        .find(|row| !vendor_of_runtime_model(runtime, &row.model).is_unknown())
        .map_or(default, |row| pick(Some(&row.model)))
}

#[test]
fn reviewer_plan_pins_a_known_route_only_for_an_unknown_default() {
    let mut policy = SpawnModelPolicy {
        catalog: ["fixture/m-work", "gpt-6-pi"]
            .map(|model| SpawnCatalogEntry {
                runtime: "pi".into(),
                model: model.into(),
                cli_id: None,
                efforts: vec![],
                tier: None,
            })
            .into(),
        assignments: Default::default(),
    };
    let route = reviewer_plan(&policy, "pi.pi");
    assert_eq!(route.model.as_deref(), Some("gpt-6-pi"));
    assert_eq!(route.source, Some(ValueSource::Written));
    assert!(route.offered(&policy));
    assert!(!route.vendor().is_unknown());
    policy.assignments.entry("pi".into()).or_default().insert(
        "reviewer".into(),
        crate::models::SpawnAssignment {
            model: "fixture/m-work".into(),
            effort: None,
        },
    );
    let fixed = reviewer_plan(&policy, "pi.pi");
    assert_eq!(fixed.source, Some(ValueSource::Policy));
    assert!(fixed.vendor().is_unknown());
    policy.assignments.clear();
    policy.catalog.pop();
    assert!(reviewer_plan(&policy, "pi.pi").vendor().is_unknown());
}

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

/// The source a trusted turn host supplies when filing a report.
#[derive(Clone, Copy)]
pub enum ReportRun<'a> {
    FinishedTurn(&'a str),
    LiveRun(&'a str),
}

pub const REPORT_RUNS: &str = "reportRunRefs";

pub fn report_run_ref(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    source: ReportRun<'_>,
) -> Result<Option<String>, WeftonError> {
    let bound = match source {
        ReportRun::FinishedTurn(_) => None,
        ReportRun::LiveRun(run) => {
            let scope = store.get("recovery_work_scope", &format!("{project}/{agent}/{run}"))?;
            let Some(attempt) = scope.as_ref().and_then(|row| field(row, "activeAttemptId")) else {
                return Ok(None);
            };
            Some((run, attempt.to_owned()))
        }
    };
    let belongs = |row: &StoredRecord| {
        field(row, "projectId") == Some(project) && field(row, "agentId") == Some(agent)
    };
    let matched = store.list_bounded(
        RUN_RECORDS,
        &|row| {
            belongs(row)
                && match source {
                    ReportRun::FinishedTurn(turn) => {
                        field(row, "kind") == Some("native-rpc")
                            && field(row, "turnId") == Some(turn)
                    }
                    ReportRun::LiveRun(_) => bound.as_ref().is_some_and(|(run, attempt)| {
                        field(row, "kind") == Some("isolation")
                            && field(row, "runId") == Some(*run)
                            && field(row, "attemptId") == Some(attempt.as_str())
                    }),
                }
        },
        1,
        100_000,
    )?;
    let wefton_state_ports::store::Bounded::Complete(mut rows) = matched else {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: "Report turn identity could not be resolved within its limit".into(),
            details: Default::default(),
        });
    };
    Ok(rows.pop().and_then(|row| match source {
        ReportRun::FinishedTurn(_) => Some(row.id),
        ReportRun::LiveRun(_) => row
            .id
            .strip_suffix("-isolation")
            .map(|id| format!("{id}-native-rpc")),
    }))
}

/// The historical run bound to an accepted report takes precedence. When
/// judging work without a report, use the seat's most recent observed run.
pub fn as_worked(
    store: &dyn StorePort,
    mut row: StoredRecord,
    task_id: Option<&str>,
) -> Result<StoredRecord, WeftonError> {
    if let Some(id) = task_id
        && let Some(task) = store.get("tasks", id)?
        && let Some(JsonValue::Object(refs)) = task.fields.get(REPORT_RUNS)
        && let Some(JsonValue::String(id)) = refs.get(&row.id)
    {
        let mut run = store.get(RUN_RECORDS, id)?;
        if run.is_none()
            && let Some(prefix) = id.strip_suffix("-native-rpc")
        {
            // A channel report can be reviewed before the turn ends.
            run = store.get(RUN_RECORDS, &format!("{prefix}-isolation"))?;
        }
        let run = run.as_ref().filter(|run| {
            field(run, "agentId") == Some(row.id.as_str())
                && field(run, "projectId") == field(&task, "projectId")
        });
        apply_run(&mut row, run);
        return Ok(row);
    }
    let task = task_id.map(|id| JsonValue::String(id.to_owned()));
    if let wefton_state_ports::store::Bounded::Complete(runs) = store.list_bounded(
        RUN_RECORDS,
        &|run| {
            field(run, "agentId") == Some(row.id.as_str())
                && run.fields.contains_key("model")
                && task.as_ref().is_none_or(|task| {
                    matches!(run.fields.get("taskIds"), Some(JsonValue::Array(ids)) if ids.contains(task))
                })
        },
        10_000,
        100_000,
    )? && let Some(run) = runs.iter().max_by(|a, b| field(a, "at").cmp(&field(b, "at")))
    {
        apply_run(&mut row, Some(run));
    }
    Ok(row)
}

fn apply_run(seat: &mut StoredRecord, run: Option<&StoredRecord>) {
    let model = run
        .and_then(|run| run.fields.get("model"))
        .cloned()
        .unwrap_or(JsonValue::Null);
    seat.fields.insert("modelId".into(), model);
    if let Some(runtime) = run.and_then(|run| field(run, "runtimeId")) {
        seat.fields
            .insert("runtimePluginId".into(), JsonValue::String(runtime.into()));
    } else if run.is_none() {
        seat.fields.remove("runtimePluginId");
    }
    seat.fields.insert(BY_RUN.into(), JsonValue::Bool(true));
}

pub fn reviewed_catalog_entry<'a>(
    catalog: &'a [SpawnCatalogEntry],
    seat: &StoredRecord,
) -> Option<&'a SpawnCatalogEntry> {
    use wefton_contracts::runtime_list::aliases::canonical_runtime_id;
    let runtime = canonical_runtime_id(field(seat, "runtimePluginId")?);
    let model = field(seat, "modelId")?;
    catalog.iter().find(|entry| {
        canonical_runtime_id(&entry.runtime) == runtime
            && (entry.model == model || entry.cli_id.as_deref() == Some(model))
    })
}

pub fn reviewed_model(catalog: &[SpawnCatalogEntry], seat: &StoredRecord) -> Option<String> {
    reviewed_catalog_entry(catalog, seat)
        .map(|entry| entry.model.clone())
        .or_else(|| field(seat, "modelId").map(str::to_owned))
}

pub fn reviewed_vendor(catalog: &[SpawnCatalogEntry], seat: &StoredRecord) -> Vendor {
    let runtime = field(seat, "runtimePluginId").unwrap_or_default();
    let model = reviewed_model(catalog, seat);
    let vendor = vendor_of_runtime_model(runtime, model.as_deref().unwrap_or_default());
    if vendor.is_unknown()
        && let Some(cli) =
            reviewed_catalog_entry(catalog, seat).and_then(|entry| entry.cli_id.as_deref())
    {
        return vendor_of_runtime_model(runtime, cli);
    }
    vendor
}

/// Whether a recorded run decided this row's model, so that changing the
/// seat cannot change the judgement.
pub fn judged_by_run(row: &StoredRecord) -> bool {
    row.fields.get(BY_RUN) == Some(&JsonValue::Bool(true))
}

#[derive(Clone, Copy)]
pub enum SeatAccount<'a> {
    Exact(Option<&'a str>),
    LastUsed,
}

/// Apply the same account's last reported model without starting an index
/// build during a seat preview. Use the bounded turn read until it is ready.
pub fn peek_account_pool(
    store: &dyn StorePort,
    agent: &str,
    runtime: &str,
    label: &str,
    stored: Option<&str>,
) -> Result<wefton_contracts::model_ids::SeatPool, WeftonError> {
    use wefton_state_ports::store::open_index;
    let account = SeatAccount::Exact(Some(label));
    if open_index::migration_done(store, open_index::KIND_SEAT_LAST)? {
        seat_pool(store, agent, runtime, account, stored)
    } else {
        legacy_seat_pool(store, agent, runtime, account, stored)
    }
}

/// The model pool of one seat on the specified account. The most recent
/// turn can have no report. Launch choices in the run's `model` field
/// are never vendor reports.
///
/// Answered from one keyed row per seat, written with each recorded
/// turn: the turn history grows one row per turn for years, so a scan
/// breaks at its cap and then no turn starts at all. A seat without a
/// row reads as a seat with no recorded turn, but only after the
/// history below it is walked to the end: no answer comes from a
/// half-built index. On a store that refuses writes (a dry-run
/// preview) the answer comes from the bounded scan, which needs no
/// write.
pub fn seat_pool(
    store: &dyn StorePort,
    agent: &str,
    runtime: &str,
    account: SeatAccount<'_>,
    stored: Option<&str>,
) -> Result<wefton_contracts::model_ids::SeatPool, WeftonError> {
    use wefton_state_ports::store::open_index;
    if let Err(error) = ensure_seat_last_index(store) {
        if open_index::is_read_only_refusal(&error) {
            return legacy_seat_pool(store, agent, runtime, account, stored);
        }
        return Err(error);
    }
    match account {
        SeatAccount::Exact(label) => {
            let row = store.get(
                open_index::OPEN_SEATS,
                &open_index::seat_id(agent, runtime, label.unwrap_or("")),
            )?;
            Ok(wefton_contracts::model_ids::SeatPool::new(
                runtime,
                label,
                stored,
                row.as_ref().and_then(|row| field(row, "tokensModel")),
            ))
        }
        SeatAccount::LastUsed => {
            let rows = match store.list_bounded(
                open_index::OPEN_SEATS,
                &|row| {
                    field(row, "agentId") == Some(agent) && field(row, "runtimeId") == Some(runtime)
                },
                64,
                open_index::OPEN_SCANNED,
            )? {
                wefton_state_ports::store::Bounded::Complete(rows) => rows,
                wefton_state_ports::store::Bounded::Exceeded { .. } => Vec::new(),
            };
            let last = rows.iter().max_by(|a, b| {
                (field(a, "at"), field(a, "turnRowId").unwrap_or_default())
                    .cmp(&(field(b, "at"), field(b, "turnRowId").unwrap_or_default()))
            });
            Ok(wefton_contracts::model_ids::SeatPool::new(
                runtime,
                last.and_then(|row| field(row, "accountLabel")),
                stored,
                last.and_then(|row| field(row, "tokensModel")),
            ))
        }
    }
}

/// The bounded scan from before the open index, for stores that
/// refuse writes (a dry-run preview): it needs no write. Every other
/// walk failure stays an error, never a guess from this scan.
fn legacy_seat_pool(
    store: &dyn StorePort,
    agent: &str,
    runtime: &str,
    account: SeatAccount<'_>,
    stored: Option<&str>,
) -> Result<wefton_contracts::model_ids::SeatPool, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let turns = store.list_bounded(
        RUN_RECORDS,
        &|run| {
            field(run, "action") == Some("send_turn")
                && field(run, "agentId") == Some(agent)
                && field(run, "runtimeId") == Some(runtime)
                && match account {
                    SeatAccount::Exact(label) => field(run, "accountLabel") == label,
                    SeatAccount::LastUsed => true,
                }
        },
        8192,
        65536,
    )?;
    let Bounded::Complete(turns) = turns else {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            message: "Seat turn history exceeds its read limit / 席位輪次歷史超出讀取上限".into(),
            details: Default::default(),
        });
    };
    let last = turns
        .iter()
        .max_by(|a, b| (field(a, "at"), &a.id).cmp(&(field(b, "at"), &b.id)));
    let label = match account {
        SeatAccount::Exact(label) => label,
        SeatAccount::LastUsed => last.and_then(|run| field(run, "accountLabel")),
    };
    Ok(wefton_contracts::model_ids::SeatPool::new(
        runtime,
        label,
        stored,
        last.and_then(|run| field(run, "tokensModel")),
    ))
}

/// Walk the turn rows to the end before answering: each page folded
/// in memory to one newest turn per seat, then all seat pointers moved
/// forward in one lookup and one batch. The walk runs once for old rows;
/// turns recorded after it move their seat pointer in the same commit.
/// A read or write that fails while walking is an error, never a guess
/// from the old scan, except on a store that refuses writes (a dry-run
/// preview), where the caller falls back to the bounded scan.
fn ensure_seat_last_index(store: &dyn StorePort) -> Result<(), WeftonError> {
    use std::collections::BTreeMap;
    use wefton_state_ports::store::open_index;
    open_index::ensure_whole(store, open_index::KIND_SEAT_LAST, RUN_RECORDS, |page| {
        type Seat = (String, String, String);
        type Newest = (String, String, Option<String>);
        let mut folded: BTreeMap<Seat, Newest> = BTreeMap::new();
        for row in page {
            if field(row, "action") != Some("send_turn") {
                continue;
            }
            let (Some(agent), Some(runtime)) = (field(row, "agentId"), field(row, "runtimeId"))
            else {
                continue;
            };
            let key = (
                agent.to_string(),
                runtime.to_string(),
                field(row, "accountLabel").unwrap_or("").to_string(),
            );
            let candidate = (
                field(row, "at").unwrap_or("").to_string(),
                row.id.clone(),
                field(row, "tokensModel").map(str::to_string),
            );
            folded
                .entry(key)
                .and_modify(|held| {
                    if candidate > *held {
                        *held = candidate.clone();
                    }
                })
                .or_insert(candidate);
        }
        let folded: Vec<open_index::SeatCandidate> = folded
            .into_iter()
            .map(
                |((agent, runtime, account), (at, row, model))| open_index::SeatCandidate {
                    agent,
                    runtime,
                    account,
                    at,
                    row,
                    model,
                },
            )
            .collect();
        open_index::advance_seat_last(store, &folded)
    })
}

pub fn seat_pool_of(
    store: &dyn StorePort,
    seat: &StoredRecord,
    account: SeatAccount<'_>,
) -> Result<wefton_contracts::model_ids::SeatPool, WeftonError> {
    seat_pool(
        store,
        &seat.id,
        field(seat, "runtimePluginId").unwrap_or_default(),
        account,
        field(seat, "modelId"),
    )
}

/// Outside sends have no session record. Their report belongs to the
/// runtime account shared by those sends, regardless of the budget charged.
pub const OUTSIDE_TURN_REPORTS: &str = "outside-turn-reports";

pub fn outside_report_id(pool: &wefton_contracts::model_ids::SeatPool) -> String {
    use std::fmt::Write;
    let mut id = String::from("outside-");
    for byte in pool.hold_pool().bytes() {
        write!(&mut id, "{byte:02x}").expect("writing a String");
    }
    id
}

pub fn outside_seat_pool(
    store: &dyn StorePort,
    runtime: &str,
    account: Option<&str>,
) -> Result<wefton_contracts::model_ids::SeatPool, WeftonError> {
    let pool = wefton_contracts::model_ids::SeatPool::new(runtime, account, None, None);
    let last = store.get(OUTSIDE_TURN_REPORTS, &outside_report_id(&pool))?;
    Ok(pool.with_report(last.as_ref().and_then(|row| field(row, "tokensModel"))))
}

pub const ACCOUNTS_COLLECTION: &str = "runtime-vendor-pools";
pub const MAX_ACCOUNTS_PER_VENDOR: usize = 16;

/// The account rows of one runtime, bounded even when the global pool is large.
pub fn vendor_account_rows(
    store: &dyn StorePort,
    runtime: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    match store.list_bounded(
        ACCOUNTS_COLLECTION,
        &|row| field(row, "vendor") == Some(runtime),
        MAX_ACCOUNTS_PER_VENDOR,
        4096,
    )? {
        Bounded::Complete(rows) => Ok(rows),
        Bounded::Exceeded { .. } => Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: "Vendor account pool is too large / 廠商帳號池過大".into(),
            details: [(
                "reason".into(),
                JsonValue::String("vendor_account_pool_over_cap".into()),
            )]
            .into_iter()
            .collect(),
        }),
    }
}

/// The account pools available to a seat, with its runtime-wide pool first.
pub fn seat_pools(
    root: &dyn StorePort,
    project: &dyn StorePort,
    seat: &StoredRecord,
) -> Result<Vec<wefton_contracts::model_ids::SeatPool>, WeftonError> {
    let default = seat_pool_of(project, seat, SeatAccount::Exact(None))?;
    let accounts = vendor_account_rows(root, default.runtime())?;
    std::iter::once(Ok(default))
        .chain(accounts.iter().map(|row| {
            let label = field(row, "label").ok_or_else(|| WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                message: "Vendor account label is missing / 缺少廠商帳號標籤".into(),
                details: Default::default(),
            })?;
            seat_pool_of(project, seat, SeatAccount::Exact(Some(label)))
        }))
        .collect()
}

pub fn pool_catalog(
    store: wefton_state_ports::store::RecordReader<'_>,
) -> Vec<wefton_contracts::launch_answer::CatalogRow> {
    store
        .get("model-policy", "policy")
        .ok()
        .flatten()
        .and_then(|row| {
            row.fields
                .get("catalog")
                .map(wefton_contracts::model_ids::catalog_from_json)
        })
        .unwrap_or_default()
}

/// Whether a seat of this runtime takes a model other than the one it has.
pub fn takes_another_model(runtime: &str) -> bool {
    // A community runtime's maker stays unknown whatever the model;
    // every other runtime serves any catalog row.
    !runtime.starts_with("unverified.")
}

/// The project's review diversity setting. `settings set` and
/// `project limits set` store it under `limits.review`, which wins over
/// the `review` section written when the project was opened.
pub fn diversity(policy: Option<&JsonValue>) -> Option<&str> {
    fn get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
        match value {
            JsonValue::Object(fields) => fields.get(key),
            _ => None,
        }
    }
    let policy = policy?;
    let limited = get(policy, "limits").and_then(|limits| get(limits, "review"));
    [limited, get(policy, "review")]
        .into_iter()
        .flatten()
        .find_map(|review| match get(review, "diversity") {
            Some(JsonValue::String(mode)) => Some(mode.as_str()),
            _ => None,
        })
}

/// One seat left out because its maker is not known.
pub struct Unknown<'a> {
    /// Whether it did the work (else it is a reviewer).
    pub author: bool,
    pub agent: &'a str,
    pub runtime: &'a str,
    pub model: &'a str,
    /// Whether `agent set-model` would change the judgement.
    pub set_model: bool,
}

/// The sentence for one seat, English and Traditional Chinese, with the
/// commands that would help.
pub fn advice(seat: &Unknown<'_>, task: Option<&str>, project: &str) -> (String, String) {
    let task = task.unwrap_or("<task-id>");
    let mut assign_cmd =
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"]);
    // A dash-led task id travels as `--task=` so the program never reads it
    // as another flag.
    assign_cmd = if task.starts_with('-') {
        assign_cmd.flag("task", task)
    } else {
        assign_cmd.arg(task)
    };
    let assign = assign_cmd
        .flag("project", project)
        .flag("reviewer", "<agent>")
        .to_string();
    let mut en = Vec::new();
    let mut zh = Vec::new();
    if seat.set_model && takes_another_model(seat.runtime) {
        let mut set_cmd =
            wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "set-model"]);
        set_cmd = if seat.agent.starts_with('-') {
            set_cmd.flag("agent", seat.agent)
        } else {
            set_cmd.arg(seat.agent)
        };
        let set = set_cmd
            .flag("project", project)
            .flag("model", "<model-id>")
            .flag("actor", "agent:<leader>|human:<name>")
            .to_string();
        en.push(format!("set a model with `{set}`"));
        zh.push(format!("以 `{set}` 設定模型"));
    }
    if seat.author {
        // No choice of reviewer helps while the worker is unknown.
        let prefer = wefton_foundation::next_command::PrintedCommand::wefton(&[
            "settings",
            "set",
            "review.diversity",
            "prefer",
        ])
        .flag("project", project)
        .flag("actor", "agent:<leader>|human:<name>")
        .to_string();
        // A person or the leader may override (same rule as the
        // assign gate): the advice names both. The command is typed,
        // so both languages show the same command.
        let (who, _) = wefton_contracts::actor_hint::who_may(
            wefton_contracts::actor_hint::CommandActors::LeaderAndPerson,
        );
        let mut person_cmd =
            wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"]);
        person_cmd = if task.starts_with('-') {
            person_cmd.flag("task", task)
        } else {
            person_cmd.arg(task)
        };
        let person = person_cmd
            .flag("project", project)
            .flag("reviewer", "<agent>")
            .arg("--override-diversity")
            .flag("actor", who)
            .to_string();
        en.push("have a worker with a known model do the task".into());
        en.push(format!("set `diversity prefer` with `{prefer}`"));
        en.push(format!("or let a person take the review with `{person}`"));
        zh.push("改由模型已知的工作者執行任務".into());
        zh.push(format!("以 `{prefer}` 改為 `diversity prefer`"));
        zh.push(format!("或由人以 `{person}` 接手審查"));
    } else {
        en.push(format!("pick another reviewer with `{assign}`"));
        zh.push(format!("以 `{assign}` 改派其他審查者"));
    }
    let role = if seat.author {
        ("worker", "工作者")
    } else {
        ("reviewer", "審查者")
    };
    unknown_vendor_sentence(
        &format!("{} {}", role.0, seat.agent),
        &format!("{} {}", role.1, seat.agent),
        seat.runtime,
        seat.model,
        &en.join("; "),
        &format!("請{}", zh.join("；")),
    )
}

/// The one command that answers the vendor question for a project.
/// `actor` is whoever runs it (the leader or the person); `allow`
/// picks the answer (`off` allows, `require` refuses).
pub fn same_vendor_answer_command(project: &str, actor: &str, allow: bool) -> String {
    // Yes is an explicitly stored `prefer` ("another vendor first, the
    // same one when there is no other"); `off` keeps its own meaning.
    let value = if allow { "prefer" } else { "require" };
    wefton_foundation::next_command::PrintedCommand::wefton(&[
        "settings",
        "set",
        "review.diversity",
        value,
    ])
    .flag("project", project)
    .flag("actor", actor)
    .to_string()
}

/// The review waits because the vendor question is unanswered: what is
/// missing, the two commands (allow it for this project; sign in
/// another vendor), and what allowing means. `missing_en`/`missing_zh`
/// name why no other vendor can review; `login` is the sign-in command
/// (`wefton login <name>`, or the exact one when a signed-out runtime
/// is known). One builder, so the plan, the wait refusal and the
/// leader's one notice always say the same.
pub fn same_vendor_question(
    missing_en: &str,
    missing_zh: &str,
    project: &str,
    actor: &str,
    login: &str,
) -> String {
    let allow = same_vendor_answer_command(project, actor, true);
    format!(
        "{missing_en}, so the review waits for the leader's answer: may a vendor review its own work when no other vendor is available? To allow it for this project run `{allow}`; to sign in another vendor run `{login}` (then `wefton setup`). Allowing means the review is done by another agent of the same vendor and is not independent of that vendor / {missing_zh}，審查等待領導者的回答：沒有其他廠商可用時，可否由同廠商審查自己的工作？若允許此專案同廠商審查，執行 `{allow}`；若要登入另一家廠商，執行 `{login}`（之後執行 `wefton setup`）。允許代表審查由同廠商的另一個代理執行，且對該廠商不具獨立性"
    )
}

/// The review is held because the vendor question was answered no:
/// the reason, and the command that would allow it after all.
pub fn same_vendor_held(missing_en: &str, missing_zh: &str, project: &str, actor: &str) -> String {
    let allow = same_vendor_answer_command(project, actor, true);
    format!(
        "review held: `review.diversity=require` for this project and {missing_en}; it stays waiting until another vendor can review. To allow a same-vendor review run `{allow}` / 審查已擱置：此專案的 `review.diversity=require`，且{missing_zh}；會一直等待，直到有另一家廠商可審查。若允許同廠商審查，執行 `{allow}`"
    )
}

/// The short form for a wait that is mainly about a missing seat: the
/// leader may answer the vendor question instead of making one.
pub fn same_vendor_answer_hint(project: &str, actor: &str) -> String {
    let allow = same_vendor_answer_command(project, actor, true);
    format!(
        "or answer the vendor question for this project with `{allow}` (the review is then done by another agent of the same vendor and is not independent of that vendor) / 或以 `{allow}` 回答此專案的廠商問題（審查將由同廠商的另一個代理執行，且對該廠商不具獨立性）"
    )
}

#[cfg(test)]
mod seat_pool_open_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use wefton_foundation::core_error::ErrorCode;
    use wefton_state_ports::store::{
        AuditObligation, AuditedChange, DurableCommit, InsertRecord, VersionedPatch,
    };

    /// In-memory store that refuses every whole-collection read of the
    /// turn history, like a project whose history passed every scan cap.
    /// Keyed reads and the open collection stay available.
    struct NoScanStore {
        rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
    }

    impl NoScanStore {
        fn refused() -> WeftonError {
            WeftonError {
                code: ErrorCode::LimitExceeded,
                message: "scan refused: history past its cap".into(),
                details: BTreeMap::new(),
            }
        }
    }

    impl StorePort for NoScanStore {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(self
                .rows
                .lock()
                .unwrap()
                .get(&(collection.into(), id.into()))
                .cloned())
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            if collection == RUN_RECORDS {
                return Err(Self::refused());
            }
            Ok(self
                .rows
                .lock()
                .unwrap()
                .iter()
                .filter(|((name, _), row)| name == collection && predicate(row))
                .map(|(_, row)| row.clone())
                .collect())
        }
        fn list_ids(
            &self,
            collection: &str,
            ids: &std::collections::HashSet<&str>,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            let rows = self.rows.lock().unwrap();
            Ok(ids
                .iter()
                .filter_map(|id| rows.get(&(collection.to_string(), id.to_string())).cloned())
                .collect())
        }
        fn list_page(
            &self,
            collection: &str,
            after: &str,
            limit: usize,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            // Pages the history without scanning it whole, like the real
            // store's keyset pages; only the page is cloned, so a full
            // walk over 65,537 rows stays fast. Only whole scans are
            // refused here.
            use std::ops::Bound;
            let start = (collection.to_string(), after.to_string());
            Ok(self
                .rows
                .lock()
                .unwrap()
                .range((Bound::Excluded(start), Bound::Unbounded))
                .take_while(|((name, _), _)| name == collection)
                .take(limit)
                .map(|(_, row)| row.clone())
                .collect())
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut rows = self.rows.lock().unwrap();
            if rows.contains_key(&(collection.into(), record.id.clone())) {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "duplicate".into(),
                    details: BTreeMap::new(),
                });
            }
            let row = StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            };
            rows.insert((collection.into(), row.id.clone()), row.clone());
            Ok(DurableCommit { value: row })
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut rows = self.rows.lock().unwrap();
            let key = (collection.to_string(), id.to_string());
            let old = rows.get(&key).cloned().ok_or_else(|| WeftonError {
                code: ErrorCode::Conflict,
                message: "missing".into(),
                details: BTreeMap::new(),
            })?;
            if expected.is_some_and(|version| version != old.version) {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "stale".into(),
                    details: BTreeMap::new(),
                });
            }
            let mut next = old.clone();
            if let Some(replacement) = mutator(&mut next)? {
                next = replacement;
            }
            next.version = old.version + 1;
            rows.insert(key, next.clone());
            Ok(DurableCommit { value: next })
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            Err(Self::refused())
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            let mut rows = self.rows.lock().unwrap();
            let key = (collection.to_string(), id.to_string());
            match rows.get(&key) {
                Some(old) if expected.is_some_and(|version| version != old.version) => {
                    Err(WeftonError {
                        code: ErrorCode::Conflict,
                        message: "stale".into(),
                        details: BTreeMap::new(),
                    })
                }
                Some(_) => {
                    rows.remove(&key);
                    Ok(DurableCommit { value: true })
                }
                None => Ok(DurableCommit { value: false }),
            }
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            Err(Self::refused())
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            Err(Self::refused())
        }
        fn commit_batch(
            &self,
            changes: &[AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            // Sequential over the live map, journaling the old value of
            // every touched key: a refused change rolls the touched keys
            // back, so the batch still lands whole or not at all, with no
            // whole-map copy per batch (that copy made the 65,537-row walk
            // take half a minute).
            fn conflict(message: &str) -> WeftonError {
                WeftonError {
                    code: ErrorCode::Conflict,
                    message: message.into(),
                    details: BTreeMap::new(),
                }
            }
            fn rollback(
                rows: &mut BTreeMap<(String, String), StoredRecord>,
                journal: &mut Vec<((String, String), Option<StoredRecord>)>,
            ) {
                for (key, old) in journal.drain(..).rev() {
                    match old {
                        Some(row) => {
                            rows.insert(key, row);
                        }
                        None => {
                            rows.remove(&key);
                        }
                    }
                }
            }
            let mut rows = self.rows.lock().unwrap();
            let mut journal: Vec<((String, String), Option<StoredRecord>)> = Vec::new();
            for change in changes {
                match change {
                    AuditedChange::Insert { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        if rows.contains_key(&key) {
                            rollback(&mut rows, &mut journal);
                            return Err(conflict("duplicate"));
                        }
                        journal.push((key.clone(), None));
                        rows.insert(
                            key,
                            StoredRecord {
                                id: record.id.clone(),
                                version: 1,
                                fields: record.fields.clone(),
                            },
                        );
                    }
                    AuditedChange::Replace { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        match rows.get(&key) {
                            Some(previous) if previous.version == record.version => {
                                journal.push((key.clone(), Some(previous.clone())));
                                let mut updated = record.clone();
                                updated.version += 1;
                                rows.insert(key, updated);
                            }
                            Some(_) => {
                                rollback(&mut rows, &mut journal);
                                return Err(conflict("stale"));
                            }
                            None => {
                                rollback(&mut rows, &mut journal);
                                return Err(conflict("missing"));
                            }
                        }
                    }
                    AuditedChange::Delete {
                        collection,
                        id,
                        version,
                    } => {
                        let key = (collection.clone(), id.clone());
                        match rows.get(&key) {
                            Some(old) if old.version != *version => {
                                rollback(&mut rows, &mut journal);
                                return Err(conflict("stale"));
                            }
                            Some(old) => {
                                journal.push((key.clone(), Some(old.clone())));
                                rows.remove(&key);
                            }
                            None => {}
                        }
                    }
                    AuditedChange::Fence { .. } => {
                        rollback(&mut rows, &mut journal);
                        return Err(Self::refused());
                    }
                }
            }
            Ok(DurableCommit { value: () })
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            Err(Self::refused())
        }
        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            Err(Self::refused())
        }
    }

    fn turn_row(id: &str, agent: &str, at: &str, model: Option<&str>) -> InsertRecord {
        let mut fields = BTreeMap::from([
            ("action".into(), JsonValue::String("send_turn".into())),
            ("agentId".into(), JsonValue::String(agent.into())),
            ("runtimeId".into(), JsonValue::String("rt".into())),
            ("at".into(), JsonValue::String(at.into())),
        ]);
        fields.insert(
            "tokensModel".into(),
            model.map_or(JsonValue::Null, |model| JsonValue::String(model.into())),
        );
        InsertRecord {
            id: id.into(),
            fields,
        }
    }

    /// Past the old 65,536-row cap the pool still answers from the
    /// seat's keyed row: 65,537 turns of another agent, and no scan is
    /// attempted. Red on main (`seat_pool` scans the history).
    #[test]
    fn seat_pool_answers_past_65536_history_rows() {
        use wefton_state_ports::store::open_index;
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for index in 0..65_537 {
            store
                .insert(
                    RUN_RECORDS,
                    &turn_row(
                        &format!("other-{index:06}"),
                        "other",
                        "2026-01-01T00:00:00Z",
                        None,
                    ),
                )
                .unwrap();
        }
        let changes = open_index::seat_last_changes(
            &store,
            "a1",
            "rt",
            "",
            "2026-06-01T00:00:00Z",
            "row-newest",
            Some("model-z"),
        )
        .unwrap();
        assert!(open_index::apply_changes_best_effort(&store, &changes));
        let pool = seat_pool(&store, "a1", "rt", SeatAccount::Exact(None), None).unwrap();
        assert_eq!(pool.model(), Some("model-z"));
        // Another seat's history never leaks in; our seat reads its row.
        let other = seat_pool(&store, "other", "rt", SeatAccount::Exact(None), None).unwrap();
        assert_eq!(other.model(), None);
    }

    /// The pointer keeps the newest turn and never moves back.
    #[test]
    fn seat_last_pointer_keeps_newest() {
        use wefton_state_ports::store::open_index;
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for (at, row, model) in [
            ("2026-01-02T00:00:00Z", "row-b", "model-b"),
            ("2026-01-01T00:00:00Z", "row-a", "model-a"),
        ] {
            let changes =
                open_index::seat_last_changes(&store, "a1", "rt", "", at, row, Some(model))
                    .unwrap();
            assert!(open_index::apply_changes_best_effort(&store, &changes));
        }
        let id = open_index::seat_id("a1", "rt", "");
        let held = store.get(open_index::OPEN_SEATS, &id).unwrap().unwrap();
        assert_eq!(field(&held, "tokensModel"), Some("model-b"));
        assert_eq!(field(&held, "turnRowId"), Some("row-b"));
    }

    /// Old rows without a pointer read as no recorded turn, and one
    /// bounded walk files them: the pool never errors on history.
    #[test]
    fn seat_pool_migrates_old_turns_and_reads_empty_first() {
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        // An empty history walks to done at once and reads empty.
        let pool = seat_pool(&store, "a1", "rt", SeatAccount::Exact(None), None).unwrap();
        assert_eq!(pool.model(), None);
        drop(pool);
        // Old rows get their pointer after one bounded walk; whole scans
        // stay refused throughout.
        let paged = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        paged
            .insert(
                RUN_RECORDS,
                &turn_row("row-a", "a1", "2026-01-01T00:00:00Z", Some("model-a")),
            )
            .unwrap();
        paged
            .insert(
                RUN_RECORDS,
                &turn_row("row-b", "a1", "2026-01-02T00:00:00Z", Some("model-b")),
            )
            .unwrap();
        seat_pool(&paged, "a1", "rt", SeatAccount::Exact(None), None).unwrap();
        // One page held both rows, so the walk is done and the newest won.
        use wefton_state_ports::store::open_index;
        assert!(open_index::migration_done(&paged, open_index::KIND_SEAT_LAST).unwrap());
        let id = open_index::seat_id("a1", "rt", "");
        let held = paged.get(open_index::OPEN_SEATS, &id).unwrap().unwrap();
        assert_eq!(field(&held, "tokensModel"), Some("model-b"));
    }

    /// Old turns without pointers: the FIRST call walks them all, so the
    /// newest turn wins even when it sorts past the first page. Red before
    /// The first call answered from one page: model-old.
    #[test]
    fn seat_pool_walks_old_turns_before_first_answer() {
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for index in 0..300 {
            store
                .insert(
                    RUN_RECORDS,
                    &turn_row(
                        &format!("a-{index:06}"),
                        "a1",
                        "2026-01-01T00:00:00Z",
                        Some("model-old"),
                    ),
                )
                .unwrap();
        }
        store
            .insert(
                RUN_RECORDS,
                &turn_row("z-new", "a1", "2026-06-01T00:00:00Z", Some("model-new")),
            )
            .unwrap();
        let pool = seat_pool(&store, "a1", "rt", SeatAccount::Exact(None), None).unwrap();
        assert_eq!(pool.model(), Some("model-new"));
    }
}
