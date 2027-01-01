use super::{Result, unavailable};
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::HashMap,
    path::Path,
    time::{Instant, SystemTime},
};
use wefton_foundation::{core_error::JsonValue, runtime_time::parse_iso_time};
use wefton_review::review::{
    ledger::{IdentitySnapshot, ReviewPurpose, decode_ledger_event},
    optimizer_stats::recorded_author_choice,
};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::StoredRecord;
use wefton_storage::st_store::sqlite_snapshot::scan_snapshot;

pub(super) type Tokens = [Option<u128>; 4];
const UNKNOWN_TOKENS: Tokens = [None; 4];

pub(super) struct Sample {
    pub(super) tier: Option<String>,
    pub(super) unit: &'static str,
    pub(super) identity: Seat,
    pub(super) pack: Option<Vec<String>>,
    pub(super) accepted: Option<Acceptance>,
    pub(super) first_pass: bool,
    pub(super) tokens: Tokens,
    pub(super) weighted_cost: Option<u128>,
}

pub(super) struct Acceptance {
    pub(super) rounds: u64,
    pub(super) seconds: Option<f64>,
}

#[derive(Default)]
pub(super) struct Seat {
    pub(super) id: Option<String>,
    pub(super) runtime: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) vendor: Option<String>,
    pub(super) role: Option<String>,
}

struct Review {
    at: SystemTime,
    id: String,
    round: u32,
    pass: bool,
    author: IdentitySnapshot,
    model: Option<String>,
    role: Option<String>,
}

struct Pass {
    at: SystemTime,
    id: String,
    round: u32,
    tier: Option<String>,
}

struct Task {
    tier: Option<String>,
    unit: &'static str,
    pack: Option<Vec<String>>,
    assignee: Option<String>,
    dispatch: Option<SystemTime>,
    finished: bool,
    updated: Option<SystemTime>,
    first: Option<Review>,
    pass: Option<Pass>,
    tokens: Option<Tokens>,
    weighted_cost: Option<Option<u128>>,
    model: Option<(SystemTime, String, String)>,
}

fn field<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) if !value.is_empty() && value.len() <= 256 => Some(value),
        _ => None,
    }
}

pub(super) fn project_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn load_task(row: &StoredRecord) -> Task {
    let tier = field(row, "tier")
        .filter(|tier| matches!(*tier, "T0" | "T1" | "T2" | "T3"))
        .map(str::to_owned);
    let pack = match row.fields.get("skills") {
        Some(JsonValue::Array(skills)) if skills.len() <= 16 => skills
            .iter()
            .map(|skill| match skill {
                JsonValue::String(id) if project_id(id) => Some(id.clone()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    Task {
        tier,
        unit: if field(row, "unitType").or_else(|| field(row, "taskClass")) == Some("spec") {
            "spec"
        } else {
            "code"
        },
        pack,
        assignee: field(row, "assignee").map(str::to_owned),
        dispatch: field(row, "dispatchedAt")
            .or_else(|| field(row, "assignedAt"))
            .and_then(timestamp),
        finished: matches!(
            field(row, "state"),
            Some("DONE" | "FAILED" | "CANCELLED" | "CLOSED")
        ),
        updated: field(row, "updatedAt").and_then(timestamp),
        first: None,
        pass: None,
        tokens: None,
        weighted_cost: None,
        model: None,
    }
}

fn timestamp(text: &str) -> Option<SystemTime> {
    let year = text.as_bytes().get(..4)?;
    (text.as_bytes().get(4) == Some(&b'-') && year.iter().all(u8::is_ascii_digit))
        .then(|| parse_iso_time(text))
        .flatten()
}

fn pass_model(row: &StoredRecord) -> Option<String> {
    let JsonValue::Object(receipt) = row.fields.get("pass_receipt")? else {
        return None;
    };
    let JsonValue::String(cell) = receipt.get("cell")? else {
        return None;
    };
    let (_, rest) = cell.split_once('|')?;
    let (model, _) = rest.rsplit_once('|')?;
    (!model.is_empty()).then(|| model.to_owned())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Turn<'a> {
    #[serde(borrow)]
    project_id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    kind: Option<Cow<'a, str>>,
    #[serde(borrow)]
    action: Option<Cow<'a, str>>,
    #[serde(borrow)]
    turn_id: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    task_ids: Vec<Cow<'a, str>>,
    task_ids_total: Option<usize>,
    #[serde(borrow)]
    at: Option<Cow<'a, str>>,
    #[serde(borrow)]
    agent_id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    tokens_model: Option<Cow<'a, str>>,
    #[serde(borrow)]
    runtime_id: Option<Cow<'a, str>>,
    tokens_providers: Option<Vec<serde_json::Value>>,
    tokens_in: Option<u64>,
    tokens_cache_write: Option<u64>,
    tokens_cache_read: Option<u64>,
    tokens_out: Option<u64>,
}

impl Turn<'_> {
    fn costs(&self) -> Tokens {
        // Shared turns don't have per-task counters to apportion.
        if let [_] = self.task_ids.as_slice() {
            let input = if self.runtime_id.as_deref() == Some("openai.codex")
                && self.tokens_providers.as_ref().is_none_or(Vec::is_empty)
            {
                self.tokens_in
                    .zip(self.tokens_cache_read)
                    .and_then(|(input, cached)| input.checked_sub(cached))
            } else {
                self.tokens_in
            };
            [
                input,
                self.tokens_cache_write,
                self.tokens_cache_read,
                self.tokens_out,
            ]
            .map(|count| count.map(u128::from))
        } else {
            UNKNOWN_TOKENS
        }
    }
}

impl Task {
    fn observe_turn(&mut self, turn: &Turn<'_>, id: &str, costs: Tokens) {
        let prior = self.tokens.get_or_insert([Some(0); 4]);
        for (old, new) in prior.iter_mut().zip(costs) {
            *old = old.zip(new).map(|(old, new)| old + new);
        }

        // Direct Codex input includes cache writes, so no separate write
        // measurement is needed to price the input it reported.
        let direct_codex = turn.runtime_id.as_deref() == Some("openai.codex")
            && turn.tokens_providers.as_ref().is_none_or(Vec::is_empty);
        let write_for_cost = if direct_codex && costs[1].is_none() {
            Some(0)
        } else {
            costs[1]
        };
        let cost = costs[0]
            .zip(write_for_cost)
            .zip(costs[2].zip(costs[3]))
            .and_then(|((input, write), (read, output))| {
                input
                    .checked_mul(100)?
                    .checked_add(write.checked_mul(125)?)?
                    .checked_add(read.checked_mul(10)?)?
                    .checked_add(output.checked_mul(500)?)
            });
        let prior = self.weighted_cost.get_or_insert(Some(0));
        *prior = prior.zip(cost).and_then(|(a, b)| a.checked_add(b));

        let author = self
            .first
            .as_ref()
            .map(|review| review.author.identity.as_str())
            .or(self.assignee.as_deref());
        if let (Some(agent), Some(model), Some(at)) = (
            turn.agent_id.as_deref(),
            turn.tokens_model
                .as_deref()
                .filter(|model| !model.is_empty()),
            turn.at.as_deref().and_then(timestamp),
        ) && Some(agent) == author
            && self.first.as_ref().is_none_or(|review| at <= review.at)
            && self
                .model
                .as_ref()
                .is_none_or(|(old_at, old_id, _)| (at, id) < (*old_at, old_id.as_str()))
        {
            self.model = Some((at, id.into(), model.into()));
        }
    }

    fn sample(self, roles: &HashMap<String, String>, incomplete_links: bool) -> Sample {
        let reviewed = self.first.as_ref();
        let identity = reviewed.map(|review| &review.author);
        let id = identity
            .map(|author| author.identity.clone())
            .or(self.assignee);
        let role = reviewed
            .and_then(|review| review.role.clone())
            .or_else(|| id.as_ref().and_then(|id| roles.get(id)).cloned());
        let pass_at = self.pass.as_ref().map(|pass| pass.at);
        let seconds = pass_at
            .zip(self.dispatch)
            .filter(|(_, dispatch)| reviewed.is_none_or(|review| *dispatch <= review.at))
            .and_then(|(pass, dispatch)| pass.duration_since(dispatch).ok())
            .map(|elapsed| elapsed.as_secs_f64());
        Sample {
            tier: self.tier,
            unit: self.unit,
            identity: Seat {
                id,
                runtime: identity.and_then(|author| author.runtime.clone()),
                model: self
                    .model
                    .map(|(_, _, model)| model)
                    .or_else(|| reviewed.and_then(|review| review.model.clone())),
                effort: identity.and_then(|author| author.effort.clone()),
                vendor: identity.and_then(|author| author.vendor.clone()),
                role,
            },
            pack: self.pack,
            accepted: self.pass.map(|pass| Acceptance {
                rounds: u64::from(pass.round) + 1,
                seconds,
            }),
            first_pass: reviewed.is_some_and(|review| review.round == 0 && review.pass),
            tokens: if incomplete_links {
                UNKNOWN_TOKENS
            } else {
                self.tokens.unwrap_or(UNKNOWN_TOKENS)
            },
            weighted_cost: if incomplete_links {
                None
            } else {
                self.weighted_cost.flatten()
            },
        }
    }
}

pub(super) fn projects(root: &Path, end: Instant) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut budget = 256;
    scan_snapshot(root, end, |snapshot| {
        snapshot.visit("projects", &mut budget, |id, _, _| {
            if !project_id(id) {
                return Err(unavailable("invalid stored project ID"));
            }
            ids.push(id.to_owned());
            Ok(())
        })
    })?;
    Ok(ids)
}

pub(super) fn collect(
    root: &Path,
    project: &str,
    since: Option<SystemTime>,
    end: Instant,
    budget: &mut usize,
    mut add: impl FnMut(Sample),
) -> Result<()> {
    let dir = root.join("projects").join(project);
    scan_snapshot(&dir, end, |snapshot| {
        let mut tasks = HashMap::new();
        snapshot.visit_records("tasks", budget, |row| {
            if field(&row, "projectId") == Some(project)
                && !row.fields.contains_key("second_look_of")
            {
                let task = load_task(&row);
                tasks.insert(row.id, task);
            }
            Ok(())
        })?;
        snapshot.visit_records("quality-events", budget, |row| {
            if field(&row, "event_type") != Some("verdict")
                || field(&row, "project_id") != Some(project)
            {
                return Ok(());
            }
            let Some(task) = field(&row, "task_id").and_then(|id| tasks.get_mut(id)) else {
                return Ok(());
            };
            let event = decode_ledger_event(&row)?;
            if event.purpose != ReviewPurpose::Production || event.audit_of.is_some() {
                return Ok(());
            }
            let pass = event.verdict == Verdict::Pass;
            let order = (event.date, row.id.as_str());
            if pass
                && task
                    .pass
                    .as_ref()
                    .is_none_or(|old| order < (old.at, old.id.as_str()))
            {
                let tier = match row.fields.get("pass_receipt") {
                    Some(JsonValue::Object(receipt)) => match receipt.get("tier") {
                        Some(JsonValue::String(tier))
                            if matches!(tier.as_str(), "T0" | "T1" | "T2" | "T3") =>
                        {
                            Some(tier.clone())
                        }
                        _ => None,
                    },
                    _ => None,
                };
                task.pass = Some(Pass {
                    at: event.date,
                    id: row.id.clone(),
                    round: event.round,
                    tier,
                });
            }
            // A late verdict can arrive out of key order. Prefer the earliest
            // verdict at the lowest recorded round for choice attribution.
            if task.first.as_ref().is_none_or(|first| {
                (event.round, order) < (first.round, (first.at, first.id.as_str()))
            }) {
                let (role, model) = recorded_author_choice(&row)
                    .map(|(role, model)| (Some(role), Some(model)))
                    .unwrap_or_default();
                task.first = Some(Review {
                    at: event.date,
                    model: model.or_else(|| pass_model(&row)),
                    role,
                    id: row.id,
                    round: event.round,
                    pass,
                    author: event.author,
                });
            }
            Ok(())
        })?;
        tasks.retain(|_, task| {
            let finished = task.pass.is_some() || task.finished;
            let completed = task.pass.as_ref().map(|pass| pass.at).or(task.updated);
            finished && since.is_none_or(|since| completed.is_some_and(|at| at >= since))
        });
        if tasks.is_empty() {
            return Ok(());
        }

        let mut roles = HashMap::new();
        snapshot.visit_records("agents", budget, |row| {
            if let Some(role) = field(&row, "role") {
                roles.insert(row.id.clone(), role.to_owned());
            }
            Ok(())
        })?;

        let mut incomplete_links = false;
        snapshot.visit(
            wefton_usage::scorecard::TURN_COLLECTION,
            budget,
            |id, _, body| {
                let turn: Turn<'_> = serde_json::from_str(body).map_err(unavailable)?;
                if turn.project_id.as_deref() != Some(project)
                    || turn.kind.as_deref() != Some("native-rpc")
                    || turn.action.as_deref() != Some("send_turn")
                    || turn.turn_id.as_deref().is_none_or(str::is_empty)
                {
                    return Ok(());
                }
                incomplete_links |= turn
                    .task_ids_total
                    .is_some_and(|total| total > turn.task_ids.len());
                let costs = turn.costs();
                for task_id in &turn.task_ids {
                    if let Some(task) = tasks.get_mut(task_id.as_ref()) {
                        task.observe_turn(&turn, id, costs);
                    }
                }
                Ok(())
            },
        )?;
        for mut task in tasks.into_values() {
            // A discrepancy may be a tier change following dispatch.
            // Keep those results out of comparisons at a known tier.
            if let Some(passed_tier) = task.pass.as_ref().and_then(|pass| pass.tier.as_ref()) {
                match &task.tier {
                    Some(tier) if tier != passed_tier => task.tier = None,
                    None => task.tier = Some(passed_tier.clone()),
                    Some(_) => {}
                }
            }
            add(task.sample(&roles, incomplete_links));
        }
        Ok(())
    })?;
    Ok(())
}

/// One query on a pinned snapshot. The model is the one that signed the
/// sampled PASS, even if the seat changed models or was retired later.
pub(in crate::optimizer) fn second_looks(
    context: &super::GlobalContext,
    project: &str,
    json: bool,
    out: &mut dyn super::Write,
) -> Result<super::ExitCode> {
    use wefton_review_rules::second_look::{Comparison, compare};
    if !project_id(project) {
        return Err(super::super::invalid());
    }
    #[derive(Default, serde::Serialize)]
    struct Counts {
        second_looks: u64,
        agreed: u64,
        missed: u64,
        pending: u64,
        cancelled: u64,
        weighted_tokens: Option<f64>,
    }
    let mut budget = super::SCAN_ROWS;
    let mut groups = std::collections::BTreeMap::<String, Counts>::new();
    let dir = context.data_dir.join("projects").join(project);
    scan_snapshot(&dir, Instant::now() + super::SCAN_TIME, |snapshot| {
        let mut samples = HashMap::new();
        snapshot.visit_records("tasks", &mut budget, |row| {
            if field(&row, "projectId") == Some(project)
                && field(&row, "second_look_of").is_some()
                && let Some(first) = field(&row, "sampleReview")
            {
                let verdict = match row.fields.get("reviews") {
                    Some(JsonValue::Array(rows)) => rows.first().and_then(|v| match v {
                        JsonValue::Object(v) => match v.get("verdict") {
                            Some(JsonValue::String(s)) if s == "PASS" || s == "FAIL" => {
                                Some(compare(s == "PASS"))
                            }
                            _ => None,
                        },
                        _ => None,
                    }),
                    _ => None,
                };
                samples.insert(row.id.clone(), (first.to_owned(), verdict, load_task(&row)));
            }
            Ok(())
        })?;
        if samples.is_empty() {
            return Ok(());
        }
        let mut models = HashMap::new();
        snapshot.visit_records("review-records", &mut budget, |row| {
            if let Some(model) = field(&row, "reviewerModel") {
                models.insert(row.id.clone(), model.to_owned());
            }
            Ok(())
        })?;
        let mut incomplete = false;
        snapshot.visit(
            wefton_usage::scorecard::TURN_COLLECTION,
            &mut budget,
            |id, _, body| {
                let turn: Turn<'_> = serde_json::from_str(body).map_err(unavailable)?;
                if turn.project_id.as_deref() == Some(project)
                    && turn.kind.as_deref() == Some("native-rpc")
                    && turn.action.as_deref() == Some("send_turn")
                    && turn.turn_id.as_deref().is_some_and(|id| !id.is_empty())
                {
                    incomplete |= turn
                        .task_ids_total
                        .is_some_and(|count| count > turn.task_ids.len());
                    for key in &turn.task_ids {
                        if let Some((_, _, task)) = samples.get_mut(key.as_ref()) {
                            task.observe_turn(&turn, id, turn.costs());
                        }
                    }
                }
                Ok(())
            },
        )?;
        for (first, verdict, task) in samples.into_values() {
            let model = models.get(&first).map_or("unknown", String::as_str);
            let counts = groups.entry(model.into()).or_insert_with(|| Counts {
                weighted_tokens: Some(0.0),
                ..Counts::default()
            });
            match verdict {
                Some(Comparison::Agrees) => counts.agreed += 1,
                Some(Comparison::Missed) => counts.missed += 1,
                None if task.finished => counts.cancelled += 1,
                None => counts.pending += 1,
            }
            counts.second_looks = counts.agreed + counts.missed;
            counts.weighted_tokens = counts
                .weighted_tokens
                .zip(task.weighted_cost.flatten())
                .filter(|_| !incomplete)
                .map(|(old, cost)| old + cost as f64 / 100.0);
        }
        Ok(())
    })?;
    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({"project":project,"reviewers":groups})
        )
        .map_err(unavailable)?;
    } else {
        writeln!(out,"First reviewer model | Second looks | Agreed | Missed | Pending | Cancelled | Extra weighted tokens / 初審模型 | 複審 | 一致 | 漏失 | 進行中 | 取消 | 額外加權權杖").map_err(unavailable)?;
        for (model, c) in groups {
            let cost = c
                .weighted_tokens
                .map_or_else(|| "unknown / 未知".into(), |v| format!("{v:.2}"));
            writeln!(
                out,
                "{} | {} | {} | {} | {} | {} | {cost}",
                model.escape_debug(),
                c.second_looks,
                c.agreed,
                c.missed,
                c.pending,
                c.cancelled
            )
            .map_err(unavailable)?;
        }
    }
    Ok(super::ExitCode::Success)
}
