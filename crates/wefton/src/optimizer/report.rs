//! On-demand comparison from task, verdict and turn evidence in the project store.
mod evidence;
pub(super) use evidence::second_looks;

use super::{Flags, GlobalContext, Result, Write, unavailable};
use evidence::{Sample, Seat, Tokens};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime},
};
use wefton_agents::selfopt::stats::wilson;
use wefton_cli::cli_output::ExitCode;
use wefton_foundation::{next_command, runtime_time::parse_iso_time};

const MIN_TASKS: u64 = 8;
const SCAN_ROWS: usize = 250_000;
const SCAN_TIME: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum By {
    Model,
    Effort,
    Vendor,
    Role,
    Pack,
}

impl By {
    fn choice(self, sample: &Sample) -> Option<String> {
        let seat = &sample.identity;
        let value = match self {
            Self::Model => seat.model.clone(),
            Self::Effort => seat.effort.clone(),
            Self::Vendor => seat.vendor.clone(),
            Self::Role => seat.role.clone(),
            Self::Pack => sample.pack.as_ref().map(|skills| {
                if skills.is_empty() {
                    "[]".into()
                } else {
                    skills.join(", ")
                }
            }),
        };
        value.filter(|text| !text.chars().any(char::is_control))
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Group {
    tier: Option<String>,
    unit: &'static str,
    choice: Option<String>,
}

struct Totals {
    tasks: u64,
    accepted: u64,
    first_pass: u64,
    rounds: u64,
    seconds: Option<f64>,
    tokens: Tokens,
    weighted_cost: Option<u128>,
    advice: Option<Advice>,
}

impl Default for Totals {
    fn default() -> Self {
        Self {
            tasks: 0,
            accepted: 0,
            first_pass: 0,
            rounds: 0,
            seconds: Some(0.),
            tokens: [Some(0); 4],
            weighted_cost: Some(0),
            advice: None,
        }
    }
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    group: Group,
    finished_tasks: u64,
    sample_size: u64,
    accepted_results: u64,
    first_review_passes: u64,
    first_review_wilson_90: [f64; 2],
    mean_rounds_to_pass: Option<f64>,
    mean_seconds_to_pass: Option<f64>,
    cost_per_accepted: Option<f64>,
    tokens_per_accepted: TokenParts,
    too_few_to_judge: bool,
    #[serde(skip)]
    advice: Option<Advice>,
}

#[derive(Serialize)]
struct TokenParts {
    input: Option<f64>,
    cache_write: Option<f64>,
    cache_read: Option<f64>,
    output: Option<f64>,
}

impl Totals {
    fn add(&mut self, sample: &Sample) {
        self.tasks += 1;
        self.first_pass += u64::from(sample.first_pass);
        if let Some(pass) = &sample.accepted {
            self.accepted += 1;
            self.rounds += pass.rounds;
            self.seconds = self.seconds.zip(pass.seconds).map(|(old, new)| old + new);
        }
        for (old, new) in self.tokens.iter_mut().zip(sample.tokens) {
            *old = old.zip(new).map(|(old, new)| old + new);
        }
        self.weighted_cost = self
            .weighted_cost
            .zip(sample.weighted_cost)
            .and_then(|(a, b)| a.checked_add(b));
    }

    fn row(self, group: Group) -> Row {
        let [input, write, read, output] = self.tokens;
        let cost = self.weighted_cost.map(|cost| cost as f64 / 100.0);
        let mean = |sum: f64| (self.accepted > 0).then(|| sum / self.accepted as f64);
        let (low, high) = wilson(self.tasks, self.first_pass);
        Row {
            group,
            finished_tasks: self.tasks,
            sample_size: self.tasks,
            accepted_results: self.accepted,
            first_review_passes: self.first_pass,
            first_review_wilson_90: [low.clamp(0., 1.), high.clamp(0., 1.)],
            mean_rounds_to_pass: mean(self.rounds as f64),
            mean_seconds_to_pass: self.seconds.and_then(mean),
            cost_per_accepted: cost.and_then(mean),
            tokens_per_accepted: TokenParts {
                input: input.and_then(|sum| mean(sum as f64)),
                cache_write: write.and_then(|sum| mean(sum as f64)),
                cache_read: read.and_then(|sum| mean(sum as f64)),
                output: output.and_then(|sum| mean(sum as f64)),
            },
            too_few_to_judge: self.tasks < MIN_TASKS,
            advice: self.advice,
        }
    }
}

#[derive(Serialize)]
struct Recommendation<'a> {
    tier: &'a str,
    unit: &'a str,
    choice: &'a str,
    #[serde(flatten)]
    advice: Option<&'a Advice>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Advice {
    project: String,
    command: String,
}

#[derive(Serialize)]
struct Report<'a> {
    by: By,
    project: Option<&'a str>,
    since: Option<&'a str>,
    rows: &'a [Row],
    summary: &'a str,
    recommendations: &'a [Recommendation<'a>],
}

/// Find the highest lower bound once, then compare it against every other
/// row in the cohort. Wilson intervals apply to first-review pass rates.
/// Weighted cost is an observed check on the recommendation, not an interval.
fn winner(rows: &[Row]) -> Option<&Row> {
    if rows.len() < 2
        || rows.iter().any(|row| {
            row.too_few_to_judge || row.group.choice.is_none() || row.cost_per_accepted.is_none()
        })
    {
        return None;
    }
    let best = rows.iter().max_by(|left, right| {
        left.first_review_wilson_90[0].total_cmp(&right.first_review_wilson_90[0])
    })?;
    rows.iter()
        .all(|row| {
            std::ptr::eq(row, best)
                || (best.first_review_wilson_90[0] > row.first_review_wilson_90[1]
                    && best.cost_per_accepted <= row.cost_per_accepted)
        })
        .then_some(best)
}

fn command_for(by: By, sample: &Sample, project: &str, context: &GlobalContext) -> Option<String> {
    let seat = &sample.identity;
    let tier = sample.tier.as_deref()?;
    let actor = context.actor.as_deref().unwrap_or("human:<name>");
    let mut scope = vec![
        "--project".into(),
        project.into(),
        "--actor".into(),
        actor.into(),
    ];
    scope.extend(next_command::data_dir_args(
        &context.data_dir,
        &context.data_source,
    ));
    if matches!(by, By::Model | By::Effort) {
        let (flag, value) = match by {
            By::Model => ("--model", seat.model.as_ref()?),
            _ => ("--effort", seat.effort.as_ref()?),
        };
        let mut words = vec![
            "agent".into(),
            "set-model".into(),
            "<seat-name>".into(),
            flag.into(),
            value.clone(),
        ];
        words.extend(scope);
        return Some(next_command::command(&words));
    }
    if matches!(by, By::Pack) {
        let seat = seat.id.as_deref().filter(|id| evidence::project_id(id))?;
        let skills = sample.pack.as_ref()?;
        if !skills.iter().all(|id| evidence::project_id(id)) {
            return None;
        }
        // The leader can issue this directive on the next task. This is
        // the normal dispatch protocol for the selected Layer 3 skills.
        let review = match tier {
            "T0" => "none",
            "T1" => "sampled",
            _ => "full",
        };
        let mut line =
            format!("DISPATCH <task-id>: seat {seat}; tier {tier}; review {review}; reviewer any");
        if !skills.is_empty() {
            line.push_str("; skills ");
            line.push_str(&skills.join(", "));
        }
        return Some(line);
    }

    let Seat {
        runtime,
        model,
        effort,
        role,
        ..
    } = seat;
    let runtime = runtime.as_deref()?;
    let model = model.as_deref()?;
    let role = role.as_deref()?;
    let mut words: Vec<String> = [
        "agent",
        "spawn",
        "--seat",
        "--name",
        "<seat-name>",
        "--role",
        role,
        "--runtime",
        runtime,
        "--model",
        model,
        "--tier",
        tier,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if let Some(effort) = effort {
        words.extend(["--effort".into(), effort.clone()]);
    }
    words.extend(scope);
    Some(next_command::command(&words))
}

fn since_date(value: &str) -> Option<SystemTime> {
    if value.len() != 10
        || !value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return None;
    }
    let year = value[..4].parse::<u32>().ok()?;
    let month = value[5..7].parse::<usize>().ok()?;
    let day = value[8..].parse::<u32>().ok()?;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = [
        31,
        28 + u32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if year < 1970 || day == 0 || day > *days.get(month.checked_sub(1)?)? {
        return None;
    }
    parse_iso_time(&format!("{value}T00:00:00Z"))
}

pub(super) fn command(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    use crate::n01_commands::review_support::usage;
    if ["by", "since"].iter().any(|name| flags.all(name).len() > 1) {
        return Err(super::invalid());
    }
    let by = match flags.value("by").unwrap_or("model") {
        "model" => By::Model,
        "effort" => By::Effort,
        "vendor" => By::Vendor,
        "role" => By::Role,
        "pack" => By::Pack,
        _ => {
            return Err(usage(
                "Choose model, effort, vendor, role, or pack for --by. / --by 請選擇 model、effort、vendor、role 或 pack。",
            ));
        }
    };
    let since = flags.value("since").map(|value| {
        since_date(value).ok_or_else(|| usage("Use a UTC date in YYYY-MM-DD for --since. / --since 請使用 YYYY-MM-DD 格式的 UTC 日期。"))
    }).transpose()?;
    let end = Instant::now() + SCAN_TIME;
    let project = flags.value("project").or(context.project.as_deref());
    let projects = match project {
        Some(id) if evidence::project_id(id) => vec![id.to_owned()],
        Some(_) => return Err(super::invalid()),
        None => evidence::projects(&context.data_dir, end)?,
    };
    let mut groups = BTreeMap::<Group, Totals>::new();
    let mut budget = SCAN_ROWS;
    for project in projects {
        evidence::collect(
            &context.data_dir,
            &project,
            since,
            end,
            &mut budget,
            |sample| {
                let group = Group {
                    tier: sample.tier.clone(),
                    unit: sample.unit,
                    choice: by.choice(&sample),
                };
                let total = groups.entry(group).or_default();
                total.add(&sample);
                let advice = command_for(by, &sample, &project, context).map(|command| Advice {
                    project: project.clone(),
                    command,
                });
                if matches!(by, By::Vendor | By::Role) {
                    // Only print a concrete spawn if every sample supports it.
                    // Missing or conflicting evidence rules it out permanently.
                    if total.tasks == 1 {
                        total.advice = advice;
                    } else if total.advice != advice {
                        total.advice = None;
                    }
                } else if let Some(advice) = advice
                    && total.advice.as_ref().is_none_or(|old| &advice < old)
                {
                    total.advice = Some(advice);
                }
            },
        )?;
    }
    let rows: Vec<_> = groups
        .into_iter()
        .map(|(group, totals)| totals.row(group))
        .collect();
    let recommendations: Vec<_> = rows
        .chunk_by(|a, b| a.group.tier == b.group.tier && a.group.unit == b.group.unit)
        .filter_map(|cohort| {
            let row = winner(cohort)?;
            Some(Recommendation {
                tier: row.group.tier.as_deref()?,
                unit: row.group.unit,
                choice: row.group.choice.as_deref()?,
                advice: row.advice.as_ref(),
            })
        })
        .collect();
    let (summary, translated) = if rows.is_empty() {
        (
            "No finished tasks matched this report.".into(),
            "沒有符合查詢條件的已結束任務。".into(),
        )
    } else {
        conclusion(&recommendations)
    };
    if flags.has("json") || context.json_output {
        let response = Report {
            by,
            project,
            since: flags.value("since"),
            rows: &rows,
            summary: &summary,
            recommendations: &recommendations,
        };
        serde_json::to_writer(&mut *out, &response).map_err(unavailable)?;
        writeln!(out).map_err(unavailable)?;
    } else {
        let bilingual = context
            .actor
            .as_deref()
            .is_none_or(|actor| !actor.starts_with("agent:"));
        if !rows.is_empty() {
            display(out, &rows, bilingual)?;
        }
        writeln!(
            out,
            "{summary}{}",
            if bilingual {
                format!(" / {translated}")
            } else {
                String::new()
            }
        )
        .map_err(unavailable)?;
        for recommendation in recommendations {
            if let Some(advice) = recommendation.advice {
                writeln!(out, "{}", advice.command).map_err(unavailable)?;
            }
        }
    }
    Ok(ExitCode::Success)
}

fn conclusion(recommendations: &[Recommendation<'_>]) -> (String, String) {
    if recommendations.is_empty() {
        return (
            "There is no clear better choice within a task tier.".into(),
            "目前沒有證據顯示任何任務等級有明顯較好的選擇。".into(),
        );
    }
    let choices = recommendations
        .iter()
        .map(|r| format!("{} ({}/{})", r.choice, r.tier, r.unit))
        .collect::<Vec<_>>()
        .join(", ");
    (
        format!(
            "{choices} passed first review more often with equal or lower cost per accepted result."
        ),
        format!("{choices} 的初審通過率較高，每件通過成果的成本相同或較低。"),
    )
}

fn display(out: &mut dyn Write, rows: &[Row], bilingual: bool) -> Result<()> {
    let labels = "Tier / unit | Choice | Finished | First passes (90% CI) | Accepted | Mean rounds | Weighted tokens per accepted | Mean seconds to pass | Sample";
    writeln!(out, "{labels}").map_err(unavailable)?;
    if bilingual {
        writeln!(out, "等級／類型 | 選擇 | 已結束 | 初審通過（90% 信賴區間） | 通過 | 平均輪數 | 每件通過加權詞元 | 平均通過秒數 | 樣本").map_err(unavailable)?;
    }
    let unknown = if bilingual {
        "not known / 未知"
    } else {
        "not known"
    };
    let number =
        |value: Option<f64>| value.map_or_else(|| unknown.to_owned(), |n| format!("{n:.2}"));
    for row in rows {
        let note = if row.too_few_to_judge {
            if bilingual {
                " (too few to judge / 樣本不足)"
            } else {
                " (too few to judge)"
            }
        } else {
            ""
        };
        writeln!(
            out,
            "{}/{} | {} | {} | {} ({:.0}–{:.0}%) | {} | {} | {} | {} | {}{note}",
            row.group.tier.as_deref().unwrap_or(unknown),
            row.group.unit,
            row.group.choice.as_deref().unwrap_or(unknown),
            row.finished_tasks,
            row.first_review_passes,
            100. * row.first_review_wilson_90[0],
            100. * row.first_review_wilson_90[1],
            row.accepted_results,
            number(row.mean_rounds_to_pass),
            number(row.cost_per_accepted),
            number(row.mean_seconds_to_pass),
            row.sample_size,
        )
        .map_err(unavailable)?;
    }
    Ok(())
}
