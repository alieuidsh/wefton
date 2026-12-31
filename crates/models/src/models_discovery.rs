use std::collections::BTreeMap;

use wefton_foundation::core_error::{JsonNumber, JsonValue};

use crate::models_json::{parse_json, str_of};

pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

pub(crate) fn is_model_id(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    if [".md", ".txt", ".json", ".yaml", ".yml", ".html", ".htm"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        return false;
    }
    let segments: Vec<&str> = id.split('/').collect();
    (segments.len() == 1 || segments.len() == 2)
        && segments.iter().all(|seg| {
            let mut chars = seg.chars();
            matches!(chars.next(), Some(first) if first.is_ascii_alphanumeric())
                && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
        })
}

pub(crate) fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|value| !value.trim().is_empty())
}

pub(crate) fn option_rest(line: &str) -> &str {
    let trimmed = line.trim_start();
    match trimmed.strip_prefix('-') {
        Some(after) if after.starts_with(|c: char| c.is_ascii_alphabetic()) => {
            let after = &after[1..];
            after.strip_prefix(',').unwrap_or(after).trim_start()
        }
        _ => trimmed,
    }
}

pub(crate) fn is_option(line: &str) -> bool {
    let rest = option_rest(line).strip_prefix("--");
    rest.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic()))
}

pub(crate) fn is_effort_head(line: &str) -> bool {
    let Some(rest) = option_rest(line).strip_prefix("--") else {
        return false;
    };
    let after = rest.strip_prefix("reasoning-").unwrap_or(rest);
    after.strip_prefix("effort").is_some_and(|tail| {
        !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    })
}

pub(crate) fn possible_values(text: &str) -> Option<Vec<String>> {
    const LABEL: &str = "possible values:";
    let lower = text.to_ascii_lowercase();
    for (position, _) in lower.match_indices(LABEL) {
        let rest = text[position + LABEL.len()..].trim_start();
        if rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            let end = rest.find(|c: char| !(c.is_ascii_alphabetic() || matches!(c, ',' | ' ')));
            return Some(
                rest[..end.unwrap_or(rest.len())]
                    .split(',')
                    .map(str::to_string)
                    .collect(),
            );
        }
    }
    None
}

pub(crate) fn pipe_values(text: &str) -> Option<Vec<String>> {
    let runs = text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '|')));
    for run in runs.filter(|run| !run.is_empty()) {
        let parts: Vec<&str> = run.split('|').collect();
        let plain = |part: &&str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphabetic());
        if parts.len() >= 2 && parts.iter().all(plain) {
            return Some(parts.iter().map(|part| part.to_string()).collect());
        }
    }
    None
}

pub(crate) fn usage_line(text: &str) -> bool {
    text.split('\n').any(|line| {
        let lower = line.trim_start().to_ascii_lowercase();
        ["usage:", "options:", "examples:", "optional arguments:"]
            .iter()
            .any(|w| lower.starts_with(w))
    })
}

pub(crate) fn is_available_header(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    lower.strip_prefix("available models").is_some_and(|rest| {
        let rest = rest.trim_start();
        rest.strip_prefix(':').unwrap_or(rest).trim().is_empty()
    })
}

pub(crate) struct Raw {
    pub(crate) model: String,
    pub(crate) efforts: Vec<String>,
    pub(crate) cli_id: String,
    pub(crate) free: Option<bool>,
}

pub(crate) fn raw(model: String, cli_id: String) -> Raw {
    Raw {
        model,
        efforts: Vec::new(),
        cli_id,
        free: None,
    }
}

pub(crate) fn push_unique(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|known| known == value) {
        list.push(value.to_string());
    }
}

pub(crate) fn normalize_words(text: &str) -> String {
    text.to_lowercase()
        .replace('-', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn parse_slug_json(text: &str) -> Option<Vec<Raw>> {
    let JsonValue::Object(root) = parse_json(text)? else {
        return None;
    };
    let JsonValue::Array(items) = root.get("models")? else {
        return None;
    };
    let mut rows = Vec::new();
    for item in items {
        let JsonValue::Object(object) = item else {
            continue;
        };
        let hidden = str_of(object.get("visibility")) == Some("hide");
        let slug = str_of(object.get("slug")).filter(|slug| is_model_id(slug));
        let (Some(slug), false) = (slug, hidden) else {
            continue;
        };
        let label = non_empty(str_of(object.get("display_name"))).unwrap_or(slug);
        let mut efforts: Vec<String> = Vec::new();
        let levels: &[JsonValue] = match object.get("supported_reasoning_levels") {
            Some(JsonValue::Array(levels)) => levels,
            _ => &[],
        };
        for level in levels {
            let JsonValue::Object(level) = level else {
                continue;
            };
            if let Some(effort) = non_empty(str_of(level.get("effort"))) {
                push_unique(&mut efforts, effort);
            }
        }
        rows.push(Raw {
            efforts,
            ..raw(normalize_words(label), slug.to_string())
        });
    }
    Some(rows)
}

pub(crate) fn tab_label(label: &str) -> String {
    let trimmed = label.trim();
    if let Some(inner) = trimmed.strip_suffix(')')
        && let Some((base, _)) = inner.rsplit_once('(')
        && !base.trim().is_empty()
    {
        return base.trim().to_lowercase();
    }
    trimmed.to_lowercase()
}

/// The trailing `(Suffix)` of a tab-list label, when the label ends
/// with one (`Gemini Neon (Max)` gives `Max`).
pub(crate) fn tab_paren(label: &str) -> Option<&str> {
    let inner = label.trim().strip_suffix(')')?;
    let (base, paren) = inner.rsplit_once('(')?;
    (!base.trim().is_empty() && !paren.is_empty()).then_some(paren)
}

/// An id/label ending pair that belongs together: `base-suffix` with
/// `Label (Suffix)`, letter case aside. Gives `(base, suffix)`.
fn belonging_ending<'a>(id: &'a str, label: &str) -> Option<(&'a str, &'a str)> {
    let (base, suffix) = id.rsplit_once('-')?;
    if base.is_empty() || suffix.is_empty() {
        return None;
    }
    let paren = tab_paren(label)?;
    suffix.eq_ignore_ascii_case(paren).then_some((base, suffix))
}

fn vendor_level(levels: Option<&[String]>, suffix: &str) -> bool {
    levels.is_none_or(|listed| {
        listed
            .iter()
            .any(|level| level.eq_ignore_ascii_case(suffix))
            || crate::models_catalog::EFFORT_SCALE
                .iter()
                .any(|level| level.eq_ignore_ascii_case(suffix))
    })
}

/// Endings that are levels of one base: the vendor's own list says so
/// for that very model. A base folds only when it shows at least two
/// such endings; a lone ending stays a model name. When the session
/// named no levels (`Some([])`), keep each full model id: the matching
/// label alone cannot distinguish a model name from an effort level.
/// An ending counts when the session list names it, or when the generic effort scale
/// does: the session list may lag the models list (a newer program
/// lists `max` variants before `--help` admits `max`), and the
/// vendor's own program still folds them.
pub(crate) fn tab_levels_of(
    text: &str,
    levels: Option<&[String]>,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut bases: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    if levels.is_some_and(|listed| listed.is_empty()) {
        return bases;
    }
    for line in split_lines(text) {
        let Some((id, label)) = line.split_once('\t') else {
            continue;
        };
        let (id, label) = (id.trim(), label.trim());
        let Some((base, suffix)) = belonging_ending(id, label) else {
            continue;
        };
        if !is_model_id(base) || !vendor_level(levels, suffix) {
            continue;
        }
        let endings = bases.entry(base.to_owned()).or_default();
        if !endings.iter().any(|seen| seen.eq_ignore_ascii_case(suffix)) {
            endings.push(suffix.to_owned());
        }
    }
    bases.retain(|_, endings| endings.len() >= 2);
    bases
}

/// Flat list of every ending any base treats as a level. Kept for
/// callers that still ask for a vocabulary; folding itself is per base.
#[allow(dead_code)]
pub(crate) fn tab_vocabulary(text: &str) -> Vec<String> {
    let mut vocab = Vec::new();
    for endings in tab_levels_of(text, None).into_values() {
        for ending in endings {
            push_unique(&mut vocab, &ending);
        }
    }
    vocab
}

/// Whether `suffix` is a level of `base` according to `levels_of`.
pub(crate) fn base_has_level(
    levels_of: &std::collections::BTreeMap<String, Vec<String>>,
    base: &str,
    suffix: &str,
) -> bool {
    levels_of.get(base).is_some_and(|endings| {
        endings
            .iter()
            .any(|ending| ending.eq_ignore_ascii_case(suffix))
    })
}

#[allow(dead_code)]
pub(crate) fn parse_tab_effort(text: &str, vocab: &[String]) -> Vec<Raw> {
    let mut rows: Vec<Raw> = Vec::new();
    for line in split_lines(text) {
        let Some((id, label)) = line.split_once('\t') else {
            continue;
        };
        let (id, label) = (id.trim(), label.trim());
        let found = vocab.iter().find_map(|effort| {
            let rest = id.strip_suffix(effort.as_str())?.strip_suffix('-')?;
            (!rest.is_empty()).then_some((rest, effort.as_str()))
        });
        let Some((base, effort)) = found else {
            continue;
        };
        if !is_model_id(base) || label.is_empty() {
            continue;
        }
        let index = match rows.iter().position(|row| row.cli_id == base) {
            Some(index) => index,
            None => {
                rows.push(raw(tab_label(label), base.to_string()));
                rows.len() - 1
            }
        };
        push_unique(&mut rows[index].efforts, effort);
    }
    rows
}

pub(crate) fn parse_provider_lines(text: &str) -> Vec<Raw> {
    let lines = split_lines(text).into_iter().map(str::trim);
    lines
        .filter(|line| is_model_id(line) && line.contains('/'))
        .map(|id| raw(id.into(), id.into()))
        .collect()
}

pub(crate) fn is_count(token: &str) -> bool {
    let digits = token
        .strip_suffix('K')
        .or_else(|| token.strip_suffix('M'))
        .unwrap_or(token);
    let mut parts = digits.splitn(2, '.');
    let all_digits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    all_digits(parts.next().unwrap_or("")) && parts.next().is_none_or(all_digits)
}

pub(crate) fn parse_pi_table(text: &str) -> Option<Vec<Raw>> {
    let mut lines = split_lines(text.trim()).into_iter();
    let header: Vec<&str> = lines.next()?.split_whitespace().collect();
    if header
        != [
            "provider", "model", "context", "max-out", "thinking", "images",
        ]
    {
        return None;
    }
    let mut rows = Vec::new();
    for line in lines.filter(|line| !line.trim().is_empty()) {
        let columns: Vec<&str> = line.split_whitespace().collect();
        let [provider, model, context, max_out, thinking, images]: [&str; 6] =
            columns.try_into().ok()?;
        let provider_ok = provider.starts_with(|c: char| c.is_ascii_alphanumeric())
            && provider
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        let ok = provider_ok
            && model.split('/').all(is_model_id)
            && is_count(context)
            && is_count(max_out)
            && matches!(thinking, "yes" | "no")
            && matches!(images, "yes" | "no");
        if !ok {
            return None;
        }
        let id = format!("{provider}/{model}");
        rows.push(raw(id.clone(), id));
    }
    Some(rows)
}

pub(crate) fn parse_id_label(text: &str) -> Option<Vec<Raw>> {
    if !split_lines(text)
        .iter()
        .any(|line| is_available_header(line))
    {
        return None;
    }
    let mut rows = Vec::new();
    for line in split_lines(text) {
        let trimmed = line.trim_start();
        let id_end =
            trimmed.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')));
        let id = &trimmed[..id_end.unwrap_or(trimmed.len())];
        let after_id = &trimmed[id.len()..];
        let after_space = after_id.trim_start();
        let Some(after_dash) = after_space.strip_prefix('-') else {
            continue;
        };
        let label = after_dash.trim();
        let gap = after_space.len() == after_id.len();
        if gap || after_dash.len() == after_dash.trim_start().len() || label.is_empty() {
            continue;
        }
        if !is_model_id(id) || !id.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            continue;
        }
        let lower = label.to_ascii_lowercase();
        let stripped = ["(default)", "(current)"]
            .into_iter()
            .find(|suffix| lower.ends_with(*suffix))
            .map_or(label, |suffix| {
                label[..label.len() - suffix.len()].trim_end()
            });
        rows.push(raw(stripped.to_lowercase(), id.to_string()));
    }
    Some(rows)
}

pub(crate) fn parse_bullets(text: &str) -> Option<Vec<Raw>> {
    if split_lines(text).iter().any(|line| {
        line.trim()
            .to_ascii_lowercase()
            .contains("not authenticated")
    }) {
        return None;
    }
    if !split_lines(text)
        .iter()
        .any(|line| is_available_header(line))
    {
        return None;
    }
    let mut rows = Vec::new();
    for line in split_lines(text) {
        let trimmed = line.trim_start();
        let Some(after_bullet) = trimmed
            .strip_prefix('*')
            .or_else(|| trimmed.strip_prefix('-'))
        else {
            continue;
        };
        let after_space = after_bullet.trim_start();
        if after_space.len() == after_bullet.len() {
            continue;
        }
        if after_space.is_empty() {
            continue;
        }
        let id_end = after_space
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')));
        let (id, tail) = after_space.split_at(id_end.unwrap_or(after_space.len()));
        let tail_ok = tail.trim().is_empty()
            || (tail.starts_with(char::is_whitespace)
                && ["(default)", "(current)"].contains(&tail.trim().to_ascii_lowercase().as_str()));
        if !tail_ok || !id.starts_with(|c: char| c.is_ascii_alphanumeric()) || !is_model_id(id) {
            return None;
        }
        rows.push(raw(id.to_lowercase(), id.to_string()));
    }
    (!rows.is_empty()).then_some(rows)
}

/// One documented `agy models` row: `<id><spaces><label>`, where the id may
/// carry an effort suffix (`gemini-4-neon-xhigh`) that the label repeats in
/// words (`Gemini Neon (XHigh)`). Every non-empty line must parse; one
/// garbled line fails the whole listing.
pub(crate) fn parse_agy_lines(text: &str) -> Option<Vec<Raw>> {
    let mut rows = Vec::new();
    for line in split_lines(text) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (id, label) = line.split_once(|c: char| c.is_whitespace())?;
        let label = label.trim();
        if !is_model_id(id) || label.is_empty() {
            return None;
        }
        let (base, mut efforts) = agy_effort(id);
        let (name, parenthetical) = strip_parenthetical(label);
        if efforts.is_empty()
            && let Some(word) = parenthetical
            && crate::models_catalog::EFFORT_SCALE.contains(&word.to_ascii_lowercase().as_str())
        {
            efforts.push(word.to_ascii_lowercase());
        }
        rows.push(Raw {
            model: name.to_lowercase(),
            efforts,
            cli_id: base,
            free: None,
        });
    }
    (!rows.is_empty()).then_some(rows)
}

fn agy_effort(id: &str) -> (String, Vec<String>) {
    for effort in crate::models_catalog::EFFORT_SCALE {
        if let Some(base) = id
            .strip_suffix(effort)
            .and_then(|stem| stem.strip_suffix('-'))
            && !base.is_empty()
        {
            return (base.to_string(), vec![effort.to_string()]);
        }
    }
    (id.to_string(), Vec::new())
}

fn strip_parenthetical(label: &str) -> (&str, Option<&str>) {
    let trimmed = label.trim();
    if let Some(inner) = trimmed.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
    {
        let name = inner[..open].trim_end();
        let word = inner[open + 1..].trim();
        if !name.is_empty() && !word.is_empty() {
            return (name, Some(word));
        }
    }
    (trimmed, None)
}

pub(crate) fn is_zero(value: Option<&JsonValue>) -> bool {
    match value {
        Some(JsonValue::Number(JsonNumber::Signed(n))) => *n == 0,
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n == 0,
        Some(JsonValue::Number(JsonNumber::Float(f))) => *f == 0.0,
        _ => false,
    }
}

pub(crate) fn provider_free(id: &str, object: &BTreeMap<String, JsonValue>) -> bool {
    let provider = non_empty(str_of(object.get("providerID")));
    let item_id = non_empty(str_of(object.get("id")));
    let (Some(provider), Some(item_id)) = (provider, item_id) else {
        return false;
    };
    let prefixed = format!("{provider}/{item_id}") == id;
    let matches = id.starts_with(&format!("{provider}/")) && (item_id == id || prefixed);
    match object.get("cost") {
        Some(JsonValue::Object(cost)) => {
            matches && is_zero(cost.get("input")) && is_zero(cost.get("output"))
        }
        _ => false,
    }
}

pub(crate) fn parse_provider_json(text: &str) -> Option<Vec<Raw>> {
    let lines = split_lines(text);
    let mut rows = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let id = lines[index].trim();
        if !(is_model_id(id) && id.contains('/')) {
            index += 1;
            continue;
        }
        let mut json = String::new();
        let mut item = None;
        let mut next = index + 1;
        while next < lines.len() {
            json.push_str(lines[next]);
            json.push('\n');
            if let Some(value) = parse_json(&json) {
                item = Some(value);
                break;
            }
            next += 1;
        }
        let Some(JsonValue::Object(object)) = item else {
            return None;
        };
        index = next + 1;
        let free = provider_free(id, &object);
        rows.push(Raw {
            free: Some(free),
            ..raw(id.to_string(), id.to_string())
        });
    }
    Some(rows)
}
