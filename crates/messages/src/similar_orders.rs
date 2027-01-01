use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

#[derive(Debug, Clone, PartialEq)]
pub struct SimilarOrder {
    pub task_id: String,
    pub title: String,
    pub assignee: String,
    pub assignee_role: String,
    pub runtime: Option<String>,
    pub tier: String,
    pub first_pass: Option<bool>,
    pub fix_rounds: u32,
    pub closed_at: String,
    pub score: f64,
}

pub trait OrderEmbedder {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, WeftonError>;
}

fn field<'a>(row: &'a StoredRecord, key: &str) -> &'a str {
    match row.fields.get(key) {
        Some(JsonValue::String(s)) => s,
        _ => "",
    }
}
fn date(row: &StoredRecord) -> (u64, u64) {
    let Some(JsonValue::Object(fields)) = row.fields.get("date") else {
        return (0, 0);
    };
    let number = |key| match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        _ => 0,
    };
    (number("secs"), number("nanos"))
}
fn number(row: &StoredRecord, key: &str) -> u64 {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).unwrap_or(0),
        _ => 0,
    }
}
fn clean(s: &str) -> String {
    s.chars().filter(|c| !matches!(*c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).map(|c| if c.is_whitespace() { ' ' } else if c.is_control() { '\0' } else { c }).filter(|c| *c != '\0').collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}
fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}
pub fn bm25_scores(query: &str, texts: &[String]) -> Vec<f64> {
    let docs: Vec<_> = texts.iter().map(|s| tokens(s)).collect();
    let avg = docs.iter().map(Vec::len).sum::<usize>() as f64 / docs.len().max(1) as f64;
    let terms: BTreeSet<_> = tokens(query).into_iter().collect();
    docs.iter()
        .map(|doc| {
            terms
                .iter()
                .map(|term| {
                    let df = docs.iter().filter(|d| d.contains(term)).count() as f64;
                    let tf = doc.iter().filter(|t| *t == term).count() as f64;
                    if tf == 0.0 {
                        return 0.0;
                    }
                    let idf = (1.0 + (docs.len() as f64 - df + 0.5) / (df + 0.5)).ln();
                    idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * doc.len() as f64 / avg))
                })
                .sum()
        })
        .collect()
}
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() {
        return 0.0;
    }
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let norm = |v: &[f32]| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    let den = norm(a) * norm(b);
    if den == 0.0 || !den.is_finite() || !dot.is_finite() {
        0.0
    } else {
        dot / den
    }
}
pub fn similar_orders(
    store: &dyn StorePort,
    project_id: &str,
    brief: &str,
    k: usize,
    embedder: Option<&dyn OrderEmbedder>,
) -> Result<Vec<SimilarOrder>, WeftonError> {
    if project_id.trim().is_empty() || project_id.contains(['/', '\\']) {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "invalid project id".into(),
            details: BTreeMap::new(),
        });
    }
    let rows = store.list("tasks", &|r| {
        wefton_feature_ports::task_wait::delivery_task(r)
            && field(r, "projectId") == project_id
            && field(r, "state") == "DONE"
    })?;
    let mut reviews = store.list("quality_events", &|r| {
        field(r, "project_id") == project_id && field(r, "event_type") == "verdict"
    })?;
    let alternate = store.list("quality-events", &|r| {
        field(r, "project_id") == project_id && field(r, "event_type") == "verdict"
    })?;
    for event in alternate {
        if !reviews.iter().any(|existing| existing.id == event.id) {
            reviews.push(event);
        }
    }
    let mut by_task: BTreeMap<&str, Vec<&StoredRecord>> = BTreeMap::new();
    for review in &reviews {
        by_task
            .entry(field(review, "task_id"))
            .or_default()
            .push(review);
    }
    let mut texts = Vec::new();
    let mut orders = Vec::new();
    for row in &rows {
        let desc = field(row, "description");
        let title = if field(row, "title").is_empty() {
            desc.lines().next().unwrap_or("")
        } else {
            field(row, "title")
        };
        texts.push(format!("{title} {desc}"));
        let mut events = by_task.get(row.id.as_str()).cloned().unwrap_or_default();
        events.sort_by(|a, b| {
            date(a)
                .cmp(&date(b))
                .then_with(|| number(a, "round").cmp(&number(b, "round")))
                .then(a.id.cmp(&b.id))
        });
        let first_pass = events.first().and_then(|r| match field(r, "verdict") {
            "PASS" => Some(true),
            "FAIL" => Some(false),
            _ => None,
        });
        let fix_rounds = match row.fields.get("reworkRound") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => {
                u32::try_from(*n).unwrap_or(u32::MAX)
            }
            Some(JsonValue::Number(JsonNumber::Signed(n))) => u32::try_from(*n).unwrap_or(0),
            _ => 0,
        };
        let agent = store.get("agents", field(row, "assignee"))?;
        let role = agent.as_ref().map(|a| field(a, "role")).unwrap_or("");
        let runtime = agent
            .as_ref()
            .map(|a| {
                let r = field(a, "runtimePluginId");
                if r.is_empty() { field(a, "runtime") } else { r }
            })
            .filter(|r| !r.is_empty())
            .map(str::to_owned);
        orders.push(SimilarOrder {
            task_id: row.id.clone(),
            title: title.into(),
            assignee: field(row, "assignee").into(),
            assignee_role: role.into(),
            runtime,
            tier: field(row, "tier").into(),
            first_pass,
            fix_rounds,
            closed_at: field(row, "updatedAt").into(),
            score: 0.0,
        });
    }
    let scores = embedder
        .and_then(|e| {
            let mut inputs = vec![brief];
            inputs.extend(texts.iter().map(String::as_str));
            let v = e.embed(&inputs).ok()?;
            if v.len() != inputs.len()
                || v.first()?.is_empty()
                || v.iter()
                    .any(|x| x.len() != v[0].len() || x.iter().any(|n| !n.is_finite()))
            {
                return None;
            }
            Some(v[1..].iter().map(|x| cosine(&v[0], x)).collect::<Vec<_>>())
        })
        .unwrap_or_else(|| bm25_scores(brief, &texts));
    for (order, score) in orders.iter_mut().zip(scores) {
        order.score = score;
    }
    orders.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.closed_at.cmp(&a.closed_at))
            .then_with(|| a.task_id.cmp(&b.task_id))
    });
    orders.truncate(k.min(10));
    Ok(orders)
}
pub fn render_similar(orders: &[SimilarOrder]) -> String {
    if orders.is_empty() {
        return "none".into();
    }
    orders
        .iter()
        .map(|o| {
            format!(
                "{} | {} | {} ({}) | {} | first pass {} | rework {}",
                clean(&o.task_id),
                clean(&o.title).chars().take(80).collect::<String>(),
                clean(&o.assignee),
                clean(&o.assignee_role),
                clean(&o.tier),
                match o.first_pass {
                    Some(true) => "PASS",
                    Some(false) => "FAIL",
                    None => "n/a",
                },
                o.fix_rounds
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
