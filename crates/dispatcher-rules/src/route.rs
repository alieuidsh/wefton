use crate::difficulty::Tier;
use wefton_contracts::review_choice::{ChoiceSeat, ChoiceSeatState, StoredAnswer};
use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogModel {
    pub runtime: String,
    pub model: String,
    pub efforts: Vec<String>,
    /// Capability class from the model catalogue's own tier label
    /// (`top`/`working`/`light`, or `high`/`mid`/`low`): the catalogue
    /// judges, never the words in the model name. `None` (the catalogue
    /// names no tier) counts as `working`: routable everywhere with a
    /// fallback note when below the tier, never holding a task forever.
    pub class: Option<String>,
    /// The runtime's launchable main model (its launch default),
    /// set at the CLI boundary from the launch records. Tiers degrade
    /// across classes instead of preferring it, so the rules keep it
    /// as a marker only.
    pub is_main_model: bool,
    pub available: bool,
    pub load_count: u64,
    pub quota_pct: Option<u32>,
    /// Hours until the short-window block ends, when the live catalog
    /// knows the hold's deadline: a hold names its end.
    pub blocked_hours_left: Option<f64>,
    /// Whether a launch of this runtime refuses an unset effort (Codex
    /// today): rows with an empty effort list route with effort `None`
    /// ("the program decides") everywhere else.
    pub effort_required: bool,
    pub hold: Option<CatalogHold>,
    /// Lower is cheaper. Used only to prefer the cheaper adequate model
    /// inside a class; never to drop below the tier's class.
    pub cost_rank: u32,
    /// Required burn rate (%/h) to consume the remaining quota
    /// before its reset, from `wefton-usage-rules` `allowance_per_hour`
    /// via the live catalog. `None` when reset time is unknown.
    pub pace_allowance: Option<f64>,
    pub pace_hours_left: Option<f64>,
    pub pace_remaining: Option<f64>,
    pub pace_window: Option<String>,
    /// Why the pool's reset is unknown, English and Traditional Chinese,
    /// set at the CLI boundary when no pace window ranked this row:
    /// `usage` and dispatch read the same saved readings, so the reason
    /// names what the readings lack. `None` for rows with a known pace.
    pub pace_unknown_why: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogHold {
    pub exhausted: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteOutcome {
    Routed(Routed),
    Hold {
        reason: String,
    },
    /// The worker leg may launch; only the review leg waits: the one
    /// review-vendor decision told the leader something and waits. The
    /// reasons name why no other vendor serves, English and Traditional
    /// Chinese separately; the CLI boundary wraps them per `ask` with
    /// the question, the seat command, or the hold, and the commands
    /// that answer it.
    ReviewHeld {
        reason_en: String,
        reason_zh: String,
        ask: ReviewHeldAsk,
    },
}

/// What a held review leg asks the leader to do: answer the vendor
/// question, make a reviewer seat of a runtime, or nothing (held).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewHeldAsk {
    Question,
    Seat { runtime: String },
    Held,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routed {
    pub runtime: String,
    pub model: String,
    pub effort: Option<String>,
    pub reason: String,
}

/// The one spelling of a runtime id: the contracts alias table
/// (trimmed, lower-cased, short names resolved). Catalog rows already
/// arrive canonical from the CLI boundary; this keeps the rules
/// correct even when a caller passes an alias.
pub fn canonical_runtime(runtime: &str) -> String {
    wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime)
}

/// Capability class of a catalog row: the catalogue's own tier label,
/// never words in the model name. `high`/`mid`/`low` read as
/// `top`/`working`/`light`; an unset or unrecognized label reads as
/// `working`, the middle: such a row serves every tier, announced when
/// below it, and never holds a task for lack of a label.
pub fn row_class(row: &CatalogModel) -> &'static str {
    match row
        .class
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "top" | "high" => "top",
        "light" | "low" => "light",
        _ => "working",
    }
}

pub fn is_placeholder(model: &str) -> bool {
    let m = model.trim().to_lowercase();
    m == "auto" || m.ends_with("-default") || m == "default"
}

/// Claude models served inside the agy account
/// are never engineers/workers; they may serve as reviewers.
pub fn is_agy_claude(row: &CatalogModel) -> bool {
    if canonical_runtime(&row.runtime) != "google.agy" {
        return false;
    }
    // Maker identification, not a diversity comparison: only a KNOWN
    // anthropic vendor counts (an unknown vendor is never Claude).
    let vendor = vendor_of_runtime_model(&row.runtime, &row.model);
    !vendor.is_unknown() && !Vendor::differs(&vendor, &Vendor::from_label("anthropic"))
}

/// Classes a tier routes, best first: the tier's own classes, then the
/// rest below (and, for T1, above) as an announced last resort. The
/// best model the person can start does the work; a hold is only for
/// quota or a block, never for a missing class.
fn tier_classes(tier: Tier) -> &'static [&'static str] {
    match tier {
        Tier::T1 => &["light", "working", "top"],
        Tier::T2 => &["working", "top", "light"],
        Tier::T3 => &["top", "working", "light"],
    }
}

/// Classes a tier serves without a fallback note.
fn worker_native(tier: Tier) -> &'static [&'static str] {
    match tier {
        Tier::T1 => &["light", "working"],
        Tier::T2 => &["working", "top"],
        Tier::T3 => &["top"],
    }
}

/// Classes a reviewer serves without a fallback note: at least the
/// task tier, cheapest adequate class first.
fn reviewer_native(task_tier: Tier) -> &'static [&'static str] {
    match task_tier {
        Tier::T1 => &["light", "working", "top"],
        Tier::T2 => &["working", "top"],
        Tier::T3 => &["top"],
    }
}

/// Reviewer classes in route order: the tier's floor first, then the
/// rest below as an announced last resort.
fn reviewer_classes(task_tier: Tier) -> &'static [&'static str] {
    match task_tier {
        Tier::T1 => &["light", "working", "top"],
        Tier::T2 => &["working", "top", "light"],
        Tier::T3 => &["top", "working", "light"],
    }
}

/// The tier's preferred effort when the row offers one; no silent
/// substitution (rows reaching the rules already offer only what the
/// launch takes, so a match always starts).
fn pick_effort(tier: Tier, efforts: &[String]) -> Option<String> {
    let pref: &[&str] = match tier {
        Tier::T1 => &["low", "medium", "none"],
        Tier::T2 => &["high", "medium", "xhigh"],
        Tier::T3 => &["xhigh", "max", "high", "ultra"],
    };
    for want in pref {
        if let Some(found) = efforts.iter().find(|e| e.eq_ignore_ascii_case(want)) {
            return Some(found.clone());
        }
    }
    None
}

/// Effort a row serves at a tier: the tier's preferred level when the
/// row offers one; `Some(None)` ("the program decides") when the row
/// offers no levels at all and the runtime takes an unset effort;
/// `None` (skip the row) otherwise — no silent substitution.
pub fn route_effort(tier: Tier, row: &CatalogModel) -> Option<Option<String>> {
    if let Some(effort) = pick_effort(tier, &row.efforts) {
        return Some(Some(effort));
    }
    if row.efforts.is_empty() && !row.effort_required {
        return Some(None);
    }
    None
}

pub fn reviewer_effort_tier(task_tier: Tier) -> Tier {
    match task_tier {
        Tier::T1 => Tier::T2,
        _ => task_tier,
    }
}

fn quota_key(row: &CatalogModel) -> (u8, u32) {
    // Unknown quota sorts after any known quota, never ahead of it.
    match row.quota_pct {
        Some(pct) => (0, pct),
        None => (1, 0),
    }
}

fn pace_value(row: &CatalogModel) -> Option<f64> {
    row.pace_allowance.filter(|v| v.is_finite())
}

fn pace_hours(row: &CatalogModel) -> Option<f64> {
    row.pace_hours_left.filter(|v| v.is_finite() && *v > 0.0)
}

/// Highest required burn rate first; unknown pace sorts after any
/// known pace and falls through to load/quota. Pace ranks per row:
/// a pool with a known reset is ordered by its burn rate whatever
/// else is unknown (live 12-28: one unknown pool used to fall the
/// whole set back to load order, and the emptier pool won).
fn pace_cmp(a: &CatalogModel, b: &CatalogModel) -> std::cmp::Ordering {
    match (pace_value(a), pace_value(b)) {
        (Some(x), Some(y)) => y
            .total_cmp(&x)
            .then_with(|| match (pace_hours(a), pace_hours(b)) {
                (Some(h1), Some(h2)) => h1.total_cmp(&h2),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.pace_window.cmp(&b.pace_window)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn format_hours_left(hours: f64) -> String {
    if hours < 1.0 {
        format!("{}m", (hours * 60.0).round().max(1.0) as u64)
    } else if hours < 48.0 {
        format!("{hours:.1}h")
    } else {
        format!("{hours:.1}h ({:.1} days)", hours / 24.0)
    }
}

fn format_hours_left_zh(hours: f64) -> String {
    if hours < 1.0 {
        format!("{}分鐘", (hours * 60.0).round().max(1.0) as u64)
    } else if hours < 48.0 {
        format!("{hours:.1}小時")
    } else {
        format!("{hours:.1}小時（{:.1}天）", hours / 24.0)
    }
}

fn pace_en(row: &CatalogModel) -> String {
    if let Some(allow) = pace_value(row) {
        let mut parts = vec![format!("pace {allow:.2}%/h")];
        if let Some(rem) = row.pace_remaining.filter(|v| v.is_finite()) {
            parts.push(format!("{rem:.1}% left"));
        }
        if let Some(hours) = pace_hours(row) {
            parts.push(format!("resets in {}", format_hours_left(hours)));
        }
        if let Some(window) = &row.pace_window {
            parts.push(format!("({window})"));
        }
        parts.push("use-it-or-lose-it first".to_string());
        parts.join(", ")
    } else {
        match row.pace_unknown_why.as_ref() {
            Some((why, _)) => format!("reset unknown ({why}), keeping lowest-quota order"),
            None => "reset unknown, keeping lowest-quota order".to_string(),
        }
    }
}

fn pace_zh(row: &CatalogModel) -> String {
    if let Some(allow) = pace_value(row) {
        let mut parts = vec![format!("配速 {allow:.2}%/小時")];
        if let Some(rem) = row.pace_remaining.filter(|v| v.is_finite()) {
            parts.push(format!("剩餘 {rem:.1}%"));
        }
        if let Some(hours) = pace_hours(row) {
            parts.push(format!("{}後重設", format_hours_left_zh(hours)));
        }
        if let Some(window) = &row.pace_window {
            parts.push(format!("（{window}）"));
        }
        parts.push("先用快到期的".to_string());
        parts.join("，")
    } else {
        match row.pace_unknown_why.as_ref() {
            Some((_, why)) => format!("重設時間未知（{why}），維持最低配額順序"),
            None => "重設時間未知，維持最低配額順序".to_string(),
        }
    }
}

fn version_key(model: &str) -> Vec<u32> {
    model
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap_or(0))
        .collect()
}

fn hold_reasons<'a>(rows: impl Iterator<Item = &'a CatalogModel>) -> Vec<String> {
    rows.filter_map(|row| {
        row.hold
            .as_ref()
            .map(|hold| format!("{} {}: {}", row.runtime, row.model, hold.reason))
    })
    .collect::<std::collections::BTreeSet<_>>()
    .into_iter()
    .collect()
}

/// The same eligibility predicate for planning workers, selecting reviewers
/// and revalidating either leg at launch.
pub fn usable(row: &CatalogModel) -> bool {
    row.available
        && !is_placeholder(&row.model)
        && row.hold.is_none()
        && (!row.effort_required || !row.efforts.is_empty())
}

fn sort_rows(rows: &mut [&CatalogModel], classes: &[&str]) {
    rows.sort_by(|a, b| {
        let rank = |row: &CatalogModel| {
            classes
                .iter()
                .position(|c| *c == row_class(row))
                .unwrap_or(9)
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| pace_cmp(a, b))
            .then_with(|| a.load_count.cmp(&b.load_count))
            .then_with(|| quota_key(a).cmp(&quota_key(b)))
            .then_with(|| a.cost_rank.cmp(&b.cost_rank))
            // Prefer the newer version within the same cost band.
            .then_with(|| version_key(&b.model).cmp(&version_key(&a.model)))
            .then_with(|| a.runtime.cmp(&b.runtime))
            .then_with(|| a.model.cmp(&b.model))
    });
}

fn candidates(tier: Tier, catalog: &[CatalogModel]) -> Vec<&CatalogModel> {
    let classes = tier_classes(tier);
    let mut rows: Vec<&CatalogModel> = catalog
        .iter()
        .filter(|row| usable(row) && classes.contains(&row_class(row)))
        .filter(|row| !is_agy_claude(row))
        .collect();
    sort_rows(&mut rows, classes);
    rows
}

pub const TOP_RESERVED: &str = "top_seat_reserved: the last top-tier seat is kept for design and review work / 最後一個頂級席位保留給設計與審查工作";

/// Lower tiers must leave a distinct idle, usable top row for design or review.
/// Reviewer-only rows can supply that reserve, duplicate listings cannot.
pub fn top_reserved(tier: Tier, catalog: &[CatalogModel], candidate: &CatalogModel) -> bool {
    tier != Tier::T3
        && row_class(candidate) == "top"
        && !catalog.iter().any(|row| {
            (row.runtime != candidate.runtime || row.model != candidate.model)
                && row.load_count == 0
                && usable(row)
                && row_class(row) == "top"
                && route_effort(Tier::T3, row).is_some()
        })
}

/// Earliest known end, in hours, of what holds a row back: the block
/// deadline for a blocked row, the quota reset for a quota or floor
/// row. `None` when the row is usable or no end is known.
fn row_ends_in(row: &CatalogModel) -> Option<f64> {
    let hold = row.hold.as_ref()?;
    let mut ends: Vec<f64> = Vec::new();
    if let Some(hours) = row
        .blocked_hours_left
        .filter(|v| v.is_finite() && *v >= 0.0)
    {
        ends.push(hours);
    }
    if (hold.exhausted || row.quota_pct.is_some_and(|pct| pct >= 100))
        && let Some(hours) = row.pace_hours_left.filter(|v| v.is_finite() && *v >= 0.0)
    {
        ends.push(hours);
    }
    ends.into_iter().min_by(|a, b| a.total_cmp(b))
}

/// Earliest known end across rows, in hours, for a hold reason.
fn ends_in(rows: &[&CatalogModel]) -> Option<f64> {
    rows.iter()
        .filter_map(|row| row_ends_in(row))
        .min_by(|a, b| a.total_cmp(b))
}

fn routed_worker(
    tier: Tier,
    chosen: &CatalogModel,
    effort: Option<String>,
    degraded: bool,
) -> Routed {
    let mut reason = format!(
        "{} routes to {} class model {} on {} (load {}, quota {}, {}); effort is the fine knob inside the tier / {} 路由至 {} 類別模型 {}（於 {}，負載 {}，配額 {}，{}）；effort 是層級內的微調鈕",
        tier.name(),
        row_class(chosen),
        chosen.model,
        canonical_runtime(&chosen.runtime),
        chosen.load_count,
        chosen
            .quota_pct
            .map(|q| format!("{q}%"))
            .unwrap_or_else(|| "unknown".into()),
        pace_en(chosen),
        tier.name(),
        row_class(chosen),
        chosen.model,
        canonical_runtime(&chosen.runtime),
        chosen.load_count,
        chosen
            .quota_pct
            .map(|q| format!("{q}%"))
            .unwrap_or_else(|| "unknown".into()),
        pace_zh(chosen)
    );
    if degraded {
        reason.push_str(&format!(
            "; no {} model can start: {}-class {} does the work / 沒有可啟動的 {} 模型：由 {} 類別的 {} 執行",
            tier.name(),
            row_class(chosen),
            chosen.model,
            tier.name(),
            row_class(chosen),
            chosen.model
        ));
    }
    if effort.is_none() {
        reason.push_str("; effort is unset: the program decides / effort 未設定：由程式決定");
    }
    Routed {
        runtime: canonical_runtime(&chosen.runtime),
        model: chosen.model.clone(),
        effort,
        reason,
    }
}

pub fn route(tier: Tier, catalog: &[CatalogModel]) -> RouteOutcome {
    // No silent effort substitution: the first candidate that offers an
    // effort allowed for this tier wins; a row with no levels at all
    // routes with effort unset when the runtime takes it.
    let all = candidates(tier, catalog);
    let mut reserved = false;
    for chosen in &all {
        let Some(effort) = route_effort(tier, chosen) else {
            continue;
        };
        if top_reserved(tier, catalog, chosen) {
            reserved = true;
            continue;
        }
        let degraded = !worker_native(tier).contains(&row_class(chosen));
        return RouteOutcome::Routed(routed_worker(tier, chosen, effort, degraded));
    }
    if reserved {
        return RouteOutcome::Hold {
            reason: TOP_RESERVED.into(),
        };
    }
    let present: Vec<&CatalogModel> = catalog
        .iter()
        .filter(|row| !is_placeholder(&row.model))
        .collect();
    if present.is_empty() {
        return RouteOutcome::Hold {
            reason: format!(
                "no usable model in the live catalog matches {}; holding instead of substituting silently / 即時目錄中沒有可用的 {} 模型；擱置而不悄悄替換",
                tier.name(),
                tier.name()
            ),
        };
    }
    if present.iter().all(|row| is_agy_claude(row)) {
        return RouteOutcome::Hold {
            reason: format!(
                "every {} candidate is a Claude model inside the agy account, which is never routed as an engineer; holding instead of substituting silently / 每個 {} 候選都是 agy 帳號內的 Claude 模型，依規定不得擔任工程師；擱置而不悄悄替換",
                tier.name(),
                tier.name()
            ),
        };
    }
    let workers: Vec<_> = present
        .into_iter()
        .filter(|row| !is_agy_claude(row))
        .collect();
    let mut causes = hold_reasons(workers.iter().copied());
    if workers.iter().any(|row| !row.available) {
        causes.insert(
            0,
            "runtime or model is not ready / 執行環境或模型尚未就緒".into(),
        );
    }
    if !causes.is_empty() {
        // A hold names its end when one is known; setting a runtime up
        // has none, so a not-ready hold carries no time.
        let ends = match ends_in(&workers) {
            Some(hours) => format!(
                "; ends in {} / {}後結束",
                format_hours_left(hours),
                format_hours_left_zh(hours)
            ),
            None => String::new(),
        };
        return RouteOutcome::Hold {
            reason: format!(
                "{} worker route on hold / 工人路由已擱置 — {}{}",
                tier.name(),
                causes.join(", "),
                ends
            ),
        };
    }
    RouteOutcome::Hold {
        reason: format!(
            "no {} candidate offers an effort allowed for this tier in the live catalog; holding instead of substituting silently / 沒有 {} 候選提供此層級允許的 effort；擱置而不悄悄替換",
            tier.name(),
            tier.name()
        ),
    }
}

/// A plan-time reviewer seat: a catalog row a working vendor offers
/// in class, with the pseudo-seat id the choice names.
struct PlanSeat<'a> {
    seat: ChoiceSeat,
    row: &'a CatalogModel,
}

/// Whether the row's vendor can work now: the row is available
/// (admitted, startable, signed in) and not at its limit for good. A
/// block or a quota with a known reset ends by itself, so the vendor
/// still works (the choice waits for it); only an exhausted quota with
/// no known end is for good.
fn vendor_works(row: &CatalogModel) -> bool {
    if !row.available {
        return false;
    }
    match &row.hold {
        None => true,
        Some(hold) if !hold.exhausted => true,
        Some(_) => row_ends_in(row).is_some(),
    }
}

/// The facts of a reviewer choice at plan time: working vendors and
/// pseudo-seats from the catalog rows a working vendor offers in class.
/// A usable row with an allowed effort is a free seat; a held row is a
/// held seat; rows that cannot serve stay invisible. Ids run in
/// routing order within each vendor group, so the choice names the
/// same row the router would have taken.
fn plan_facts<'a>(
    effort_tier: Tier,
    worker: &Vendor,
    worker_model: &str,
    catalog: &'a [CatalogModel],
    allowed: &[&str],
    answer: StoredAnswer,
) -> (
    wefton_contracts::review_choice::ReviewFacts,
    Vec<PlanSeat<'a>>,
) {
    let mut eligible: Vec<&CatalogModel> = catalog
        .iter()
        .filter(|row| allowed.contains(&row_class(row)))
        .collect();
    sort_rows(&mut eligible, allowed);
    let mut working: Vec<Vendor> = Vec::new();
    for row in catalog.iter().filter(|row| vendor_works(row)) {
        let vendor = vendor_of_runtime_model(&row.runtime, &row.model);
        if !vendor.is_unknown() && !working.iter().any(|seen| !Vendor::differs(seen, &vendor)) {
            working.push(vendor);
        }
    }
    let works = |row: &CatalogModel| {
        let vendor = vendor_of_runtime_model(&row.runtime, &row.model);
        !vendor.is_unknown() && working.iter().any(|seen| !Vendor::differs(seen, &vendor))
    };
    let mut counters = [0usize; 3];
    let mut seats = Vec::new();
    for row in eligible {
        let vendor = vendor_of_runtime_model(&row.runtime, &row.model);
        // Unknown vendors never count as working, but their rows are
        // still seats the choice may take (never as another vendor).
        if !row.available
            || is_placeholder(&row.model)
            || route_effort(effort_tier, row).is_none()
            || (!works(row) && !vendor.is_unknown())
        {
            continue;
        }
        let state = if usable(row) {
            ChoiceSeatState::Free
        } else if row.hold.is_some() {
            ChoiceSeatState::Held
        } else {
            continue;
        };
        let group = if vendor.is_unknown() {
            2
        } else if Vendor::differs(worker, &vendor) {
            0
        } else {
            1
        };
        let id = format!("{}{}", ["x", "s", "u"][group], counters[group]);
        counters[group] += 1;
        seats.push(PlanSeat {
            seat: ChoiceSeat {
                id,
                vendor,
                model: row.model.clone(),
                state,
            },
            row,
        });
    }
    let facts = wefton_contracts::review_choice::ReviewFacts {
        working_vendors: working,
        seats: seats.iter().map(|seat| seat.seat.clone()).collect(),
        author_vendors: vec![worker.clone()],
        author_seats: Vec::new(),
        author_models: vec![worker_model.to_string()],
        answer,
        // Plans name no seat yet: no wish.
        wished: None,
    };
    (facts, seats)
}

/// A runtime of a working vendor for the seat command: the first by
/// (runtime, model) among the rows that can serve, else any row of the
/// vendor, else the worker's own runtime when it is of that vendor.
fn seat_runtime_for(
    catalog: &[CatalogModel],
    vendor: &Vendor,
    worker_runtime: &str,
    worker_model: &str,
) -> Option<String> {
    let mut rows: Vec<&CatalogModel> = catalog
        .iter()
        .filter(|row| {
            let maker = vendor_of_runtime_model(&row.runtime, &row.model);
            !maker.is_unknown() && !Vendor::differs(vendor, &maker)
        })
        .collect();
    rows.sort_by(|a, b| (&a.runtime, &a.model).cmp(&(&b.runtime, &b.model)));
    rows.iter()
        .find(|row| vendor_works(row))
        .or_else(|| rows.first())
        .map(|row| row.runtime.clone())
        .or_else(|| {
            let maker = vendor_of_runtime_model(worker_runtime, worker_model);
            (!maker.is_unknown() && !Vendor::differs(vendor, &maker))
                .then(|| worker_runtime.to_string())
        })
}

pub fn reviewer_for(
    task_tier: Tier,
    worker_runtime: &str,
    worker_model: &str,
    catalog: &[CatalogModel],
    cross_vendor: bool,
    answer: StoredAnswer,
) -> RouteOutcome {
    // Reviewer tier must be at least the task tier, cheapest adequate
    // class first, then the rest below as an announced last resort.
    let allowed = reviewer_classes(task_tier);
    let in_class = || {
        catalog
            .iter()
            .filter(|row| allowed.contains(&row_class(row)))
    };
    let mut rows: Vec<&CatalogModel> = in_class().filter(|row| usable(row)).collect();
    let held_detail = |holds: Vec<String>| {
        if holds.is_empty() {
            String::new()
        } else {
            format!(" — {}", holds.join(", "))
        }
    };
    // The eligible rows passed to the sort; the maker filter below
    // only removes from that order.
    sort_rows(&mut rows, allowed);
    let effort_tier = reviewer_effort_tier(task_tier);
    if cross_vendor {
        // Another vendor is the default on every tier. The vendor
        // decision is the one review-vendor choice over plan-time
        // facts; the router only renders it: assign routes the named
        // vendor's cheapest adequate row, a seat wait holds, a tell
        // holds the review leg with what the leader must do.
        use wefton_contracts::review_choice::{ReviewChoice, TellKind};
        let worker = vendor_of_runtime_model(worker_runtime, worker_model);
        let (facts, plan_seats) =
            plan_facts(effort_tier, &worker, worker_model, catalog, allowed, answer);
        let row_of = |seat: &str| {
            plan_seats
                .iter()
                .find(|named| named.seat.id == seat)
                .map(|named| named.row)
        };
        let causes = || {
            let (mut cause_en, mut cause_zh) = fallback_causes(catalog, allowed, &worker);
            let (unknown_en, unknown_zh) = unknown_notes(
                &worker,
                worker_runtime,
                worker_model,
                catalog,
                allowed,
                false,
            );
            cause_en.push_str(&unknown_en);
            cause_zh.push_str(&unknown_zh);
            (cause_en, cause_zh)
        };
        // A plan routes; it never tells. The extra seat tell of line 3
        // is dropped here: the assignment-time ask re-tells it while
        // the other vendor still has no seat.
        let decision = wefton_review_rules::review_choice::review_choice(&facts);
        let choice = match decision.choice {
            // The assignment policy can queue to an occupied seat when
            // diversity is off. A proposed model still has to start now.
            ReviewChoice::Assign { seat, .. }
                if row_of(&seat).is_some_and(|row| row.hold.is_some()) =>
            {
                ReviewChoice::Wait { seat }
            }
            choice => choice,
        };
        match choice {
            ReviewChoice::Assign { seat, same_vendor } => {
                // An unknown vendor routes with the fallback note too:
                // it is not proven cross-vendor, and the unknown notes
                // name what would prove it.
                let unknown = row_of(&seat).is_some_and(|row| {
                    vendor_of_runtime_model(&row.runtime, &row.model).is_unknown()
                });
                let fallback = (same_vendor || unknown).then(causes);
                // The choice names the vendor; the router takes that
                // vendor's cheapest adequate free row (plan seats arrive
                // cheapest first, so the filter keeps that order).
                // Unknown vendors group with nothing: exact row.
                let mut named: Vec<&CatalogModel> = match row_of(&seat)
                    .map(|row| vendor_of_runtime_model(&row.runtime, &row.model))
                {
                    Some(vendor) if !vendor.is_unknown() => plan_seats
                        .iter()
                        .filter(|named| {
                            named.seat.state == ChoiceSeatState::Free
                                && !Vendor::differs(
                                    &vendor,
                                    &vendor_of_runtime_model(&named.row.runtime, &named.row.model),
                                )
                        })
                        .map(|named| named.row)
                        .collect(),
                    _ => row_of(&seat).into_iter().collect(),
                };
                // Within each class another model than the worker's
                // reviews first, so the cheapest adequate class still
                // wins and the same model is only the last resort of
                // its class.
                named.sort_by(|a, b| {
                    let rank = |row: &CatalogModel| {
                        allowed
                            .iter()
                            .position(|class| *class == row_class(row))
                            .unwrap_or(9)
                    };
                    rank(a)
                        .cmp(&rank(b))
                        .then_with(|| (a.model == worker_model).cmp(&(b.model == worker_model)))
                });
                if let Some(routed) = route_first_effort(&named, task_tier, effort_tier, fallback) {
                    return RouteOutcome::Routed(routed);
                }
                return RouteOutcome::Hold {
                    reason: format!(
                        "no reviewer at or above {} offers an allowed effort; holding instead of substituting silently / 沒有不低於 {} 的審查員提供允許的 effort；擱置而不悄悄替換",
                        task_tier.name(),
                        task_tier.name()
                    ),
                };
            }
            ReviewChoice::Wait { seat } => {
                // A held model can name its release time. When vendor
                // diversity is off, the notice describes the whole pool.
                let waiting = row_of(&seat);
                let other = answer != StoredAnswer::Off
                    && waiting.is_some_and(|row| {
                        Vendor::differs(&worker, &vendor_of_runtime_model(&row.runtime, &row.model))
                    });
                if other && let Some(held) = other_vendor_hold(catalog, allowed, &worker) {
                    let (unknown_en, unknown_zh) = unknown_notes(
                        &worker,
                        worker_runtime,
                        worker_model,
                        catalog,
                        allowed,
                        true,
                    );
                    let detail = held_detail(hold_reasons(in_class().filter(|row| {
                        Vendor::differs(&worker, &vendor_of_runtime_model(&row.runtime, &row.model))
                    })));
                    return RouteOutcome::Hold {
                        reason: format!(
                            "{}{detail}",
                            held.hold_reason(task_tier, &unknown_en, &unknown_zh)
                        ),
                    };
                }
                let (ends_en, ends_zh) = waiting
                    .and_then(row_ends_in)
                    .map(|hours| {
                        (
                            format!("; ends in {}", format_hours_left(hours)),
                            format!("；{}後結束", format_hours_left_zh(hours)),
                        )
                    })
                    .unwrap_or_default();
                if other {
                    let detail = held_detail(hold_reasons(in_class().filter(|row| {
                        Vendor::differs(&worker, &vendor_of_runtime_model(&row.runtime, &row.model))
                    })));
                    return RouteOutcome::Hold {
                        reason: format!(
                            "no different-vendor reviewer at or above {} can start now{}{ends_en}; holding instead of substituting silently / 沒有不同廠商且不低於 {} 的審查員現在可啟動{}{ends_zh}；擱置而不悄悄替換",
                            task_tier.name(),
                            detail,
                            task_tier.name(),
                            detail
                        ),
                    };
                }
                let detail = held_detail(hold_reasons(in_class()));
                return RouteOutcome::Hold {
                    reason: format!(
                        "no reviewer at or above {} is available in the live catalog{detail}{ends_en}; holding instead of substituting silently / 即時目錄中沒有不低於 {} 的審查員可用{detail}{ends_zh}；擱置而不悄悄替換",
                        task_tier.name(),
                        task_tier.name()
                    ),
                };
            }
            ReviewChoice::Tell { kind, vendor } => {
                let (reason_en, reason_zh) = causes();
                let ask = match kind {
                    TellKind::Question => ReviewHeldAsk::Question,
                    TellKind::Held => ReviewHeldAsk::Held,
                    TellKind::Seat => {
                        let named = Vendor::from_label(&vendor);
                        match seat_runtime_for(catalog, &named, worker_runtime, worker_model) {
                            Some(runtime) => ReviewHeldAsk::Seat { runtime },
                            None => ReviewHeldAsk::Question,
                        }
                    }
                    TellKind::Waiting | TellKind::Assigned => {
                        unreachable!("waiting and assigned notices are not tells")
                    }
                };
                return RouteOutcome::ReviewHeld {
                    reason_en,
                    reason_zh,
                    ask,
                };
            }
        }
    }
    if rows.is_empty() {
        let detail = held_detail(hold_reasons(in_class()));
        return RouteOutcome::Hold {
            reason: format!(
                "no reviewer at or above {} is available in the live catalog; holding instead of substituting silently / 即時目錄中沒有不低於 {} 的審查員可用；擱置而不悄悄替換{detail}",
                task_tier.name(),
                task_tier.name()
            ),
        };
    }
    if let Some(routed) = route_first_effort(&rows, task_tier, effort_tier, None) {
        return RouteOutcome::Routed(routed);
    }
    RouteOutcome::Hold {
        reason: format!(
            "no reviewer at or above {} offers an allowed effort; holding instead of substituting silently / 沒有不低於 {} 的審查員提供允許的 effort；擱置而不悄悄替換",
            task_tier.name(),
            task_tier.name()
        ),
    }
}

/// First row in sort order, with an optional same-vendor fallback
/// announcement appended to the reason. Like the worker route, a row
/// whose launch takes none of the tier's efforts is skipped, and a row
/// with no levels at all routes with effort unset: no silent effort
/// substitution.
fn route_first_effort(
    rows: &[&CatalogModel],
    task_tier: Tier,
    effort_tier: Tier,
    fallback: Option<(String, String)>,
) -> Option<Routed> {
    for chosen in rows {
        let Some(effort) = route_effort(effort_tier, chosen) else {
            continue;
        };
        let tier = task_tier.name();
        let model = &chosen.model;
        let runtime = canonical_runtime(&chosen.runtime);
        let class = row_class(chosen);
        let pace_en = pace_en(chosen);
        let pace_zh = pace_zh(chosen);
        let mut reason = if reviewer_native(task_tier).contains(&class) {
            format!(
                "reviewer tier is at least the task tier {tier}; reviewer {model} on {runtime} (cheapest adequate class {class}, {pace_en}) / 審查員層級不低於任務層級 {tier}；審查員 {model} 於 {runtime}（最便宜的足夠類別 {class}，{pace_zh}）"
            )
        } else {
            format!(
                "no {tier} reviewer can start; {class}-class {model} on {runtime} reviews ({pace_en}) / 沒有可啟動的 {tier} 審查員；由 {runtime} 的 {class} 類別 {model} 審查（{pace_zh}）"
            )
        };
        if effort.is_none() {
            reason.push_str("; effort is unset: the program decides / effort 未設定：由程式決定");
        }
        if let Some((cause_en, cause_zh)) = &fallback {
            reason.push_str(&format!(
                "; same-vendor fallback: {cause_en} / 同廠商備援：{cause_zh}"
            ));
        }
        return Some(Routed {
            runtime: canonical_runtime(&chosen.runtime),
            model: chosen.model.clone(),
            effort,
            reason,
        });
    }
    None
}

/// Rows of another maker than the worker's, split by why they cannot
/// serve. One classifier feeds both the hold decision and the
/// fallback note, so the two can never disagree.
struct OtherPartition<'a> {
    cross: Vec<&'a CatalogModel>,
    classed: Vec<&'a CatalogModel>,
    usable: Vec<&'a CatalogModel>,
    not_ready: bool,
    blocked: bool,
    quota: bool,
    floor: bool,
}

fn partition_other_vendor<'a>(
    catalog: &'a [CatalogModel],
    allowed: &[&str],
    worker: &Vendor,
) -> OtherPartition<'a> {
    let cross: Vec<&CatalogModel> = catalog
        .iter()
        .filter(|row| Vendor::differs(worker, &vendor_of_runtime_model(&row.runtime, &row.model)))
        .collect();
    let classed: Vec<&CatalogModel> = cross
        .iter()
        .filter(|row| allowed.contains(&row_class(row)))
        .copied()
        .collect();
    let usable_rows: Vec<&CatalogModel> =
        classed.iter().filter(|row| usable(row)).copied().collect();
    let mut not_ready = false;
    let mut blocked = false;
    let mut quota = false;
    let mut floor = false;
    for row in classed.iter().filter(|row| !usable(row)) {
        not_ready |= !row.available;
        if let Some(hold) = &row.hold {
            if hold.exhausted {
                quota = true;
            } else if hold.reason.to_ascii_lowercase().contains("floor")
                || hold.reason.to_ascii_lowercase().contains("reserve")
            {
                floor = true;
            } else {
                blocked = true;
            }
        }
    }
    OtherPartition {
        cross,
        classed,
        usable: usable_rows,
        not_ready,
        blocked,
        quota,
        floor,
    }
}

/// A hold for another vendor that ends by itself: every class-ok row
/// of another maker is set up but held by quota, a block or the
/// reserve floor. `None` means the project's same-vendor answer
/// decides instead.
struct OtherHeld {
    causes_en: Vec<&'static str>,
    causes_zh: Vec<&'static str>,
    hours_left: Option<f64>,
}

impl OtherHeld {
    fn hold_reason(&self, task_tier: Tier, unknown_en: &str, unknown_zh: &str) -> String {
        let causes_en = self.causes_en.join(", ");
        let causes_zh = self.causes_zh.join("、");
        match self.hours_left {
            Some(hours) => format!(
                "no different-vendor reviewer at or above {} is available ({}; ends in {}); holding until it ends instead of substituting silently (turn the cross-vendor switch off to allow a same-vendor reviewer){} / 沒有不同廠商且不低於 {} 的審查員可用（{}；{}後結束）；等到結束再審而不悄悄替換（關閉跨廠商開關可允許同廠商審查員）{}",
                task_tier.name(),
                causes_en,
                format_hours_left(hours),
                unknown_en,
                task_tier.name(),
                causes_zh,
                format_hours_left_zh(hours),
                unknown_zh
            ),
            None => format!(
                "no different-vendor reviewer at or above {} is available ({}); holding instead of substituting silently (turn the cross-vendor switch off to allow a same-vendor reviewer){} / 沒有不同廠商且不低於 {} 的審查員可用（{}）；擱置而不悄悄替換（關閉跨廠商開關可允許同廠商審查員）{}",
                task_tier.name(),
                causes_en,
                unknown_en,
                task_tier.name(),
                causes_zh,
                unknown_zh
            ),
        }
    }
}

fn other_vendor_hold(
    catalog: &[CatalogModel],
    allowed: &[&str],
    worker: &Vendor,
) -> Option<OtherHeld> {
    let part = partition_other_vendor(catalog, allowed, worker);
    if part.classed.is_empty() || !part.usable.is_empty() || part.not_ready {
        return None;
    }
    let mut causes_en = Vec::new();
    let mut causes_zh = Vec::new();
    if part.blocked {
        causes_en.push("short window blocked");
        causes_zh.push("短窗已封鎖");
    }
    if part.quota {
        causes_en.push("quota limit reached");
        causes_zh.push("已達配額上限");
    }
    if part.floor {
        causes_en.push("reserve floor reached");
        causes_zh.push("已達保留下限");
    }
    if causes_en.is_empty() {
        return None;
    }
    Some(OtherHeld {
        causes_en,
        causes_zh,
        hours_left: ends_in(&part.classed),
    })
}

/// Why no reviewer of another maker could serve: none set up, none
/// ready, held, out of quota, or offering no allowed effort. English
/// and Traditional Chinese fragments for the fallback reason.
fn fallback_causes(
    catalog: &[CatalogModel],
    allowed: &[&str],
    worker: &Vendor,
) -> (String, String) {
    let part = partition_other_vendor(catalog, allowed, worker);
    if part.cross.is_empty() {
        return ("no other vendor is set up".into(), "未設定其他廠商".into());
    }
    if part.classed.is_empty() {
        return (
            "no other vendor offers a model in the needed class".into(),
            "其他廠商沒有所需類別的模型".into(),
        );
    }
    if part.usable.is_empty() {
        let mut causes = hold_reasons(part.classed.iter().copied());
        if part.not_ready {
            causes.insert(0, "not ready / 未就緒".into());
        }
        if causes.is_empty() {
            causes.push("unusable / 無法使用".into());
        }
        let detail = causes.join(", ");
        return (
            format!("no other vendor is usable ({detail})"),
            format!("其他廠商皆無法使用（{detail}）"),
        );
    }
    (
        "no other vendor offers an allowed effort".into(),
        "其他廠商皆未提供允許的 effort".into(),
    )
}

/// Who is left out of a cross-vendor choice because its vendor is not
/// known, one sentence each with what would help, English and
/// Traditional Chinese, each with a leading space when not empty. The
/// worker is described by runtime and model; a catalog row has no agent,
/// so it is described the same way.
fn unknown_notes(
    worker: &Vendor,
    worker_runtime: &str,
    worker_model: &str,
    catalog: &[CatalogModel],
    allowed: &[&str],
    advise_switch: bool,
) -> (String, String) {
    use wefton_contracts::runtime_list::vendor::unknown_vendor_sentence;
    // A quota hold can be bypassed per plan with the flag; a
    // same-vendor review or a review that waits for the leader's
    // answer carries its own commands already, so no switch is named
    // there.
    let (worker_advice_en, worker_advice_zh) = if advise_switch {
        (
            "give the worker's runtime a known model in the model policy, or turn the cross-vendor switch off",
            "請在模型政策中為工作者的執行環境指定已知模型，或關閉跨廠商開關",
        )
    } else {
        (
            "give the worker's runtime a known model in the model policy",
            "請在模型政策中為工作者的執行環境指定已知模型",
        )
    };
    let (row_advice_en, row_advice_zh) = if advise_switch {
        (
            "give that runtime a known model in the model policy, or turn the cross-vendor switch off to allow a same-vendor reviewer",
            "請在模型政策中為該執行環境指定已知模型，或關閉跨廠商開關以允許同廠商審查員",
        )
    } else {
        (
            "give that runtime a known model in the model policy",
            "請在模型政策中為該執行環境指定已知模型",
        )
    };
    let mut notes: Vec<(String, String)> = Vec::new();
    if worker.is_unknown() {
        notes.push(unknown_vendor_sentence(
            &format!("worker {worker_runtime}/{worker_model}"),
            &format!("工作者 {worker_runtime}/{worker_model}"),
            worker_runtime,
            worker_model,
            worker_advice_en,
            worker_advice_zh,
        ));
    } else {
        for row in catalog
            .iter()
            .filter(|row| usable(row) && allowed.contains(&row_class(row)))
        {
            if vendor_of_runtime_model(&row.runtime, &row.model).is_unknown() {
                notes.push(unknown_vendor_sentence(
                    &format!("candidate {}/{}", row.runtime, row.model),
                    &format!("候選 {}／{}", row.runtime, row.model),
                    &row.runtime,
                    &row.model,
                    row_advice_en,
                    row_advice_zh,
                ));
            }
        }
    }
    notes.dedup();
    let (en, zh): (Vec<_>, Vec<_>) = notes.into_iter().unzip();
    let join = |notes: Vec<String>, by: &str| {
        if notes.is_empty() {
            String::new()
        } else {
            format!(" {}", notes.join(by))
        }
    };
    (join(en, "; "), join(zh, "；"))
}
