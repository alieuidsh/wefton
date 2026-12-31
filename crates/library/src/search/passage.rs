//! Select evidence inside a retrieved chunk. Query expansion happens only on
//! reads, so both keyword backends can use their existing literal indexes.
use crate::keyword::Tokenize;
use std::collections::HashMap;

const TERMS: usize = 128;
pub(super) const WINDOW: usize = 640;

pub(super) struct Query {
    pub words: String,
    forms: HashMap<String, u128>,
    count: u32,
    tokenize: Tokenize,
    quantities: bool,
}

fn inflections(word: &str) -> Vec<String> {
    if word.len() < 4 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return Vec::new();
    }
    if let Some(base) = word.strip_suffix("ies") {
        return vec![format!("{base}y")];
    }
    if let Some(base) = word.strip_suffix("ing").or_else(|| word.strip_suffix("ed"))
        && base.len() >= 3
    {
        return vec![base.to_owned(), format!("{base}e")];
    }
    if let Some(base) = word.strip_suffix('s') {
        if ["ss", "us", "is"]
            .iter()
            .any(|suffix| word.ends_with(suffix))
        {
            return Vec::new();
        }
        return vec![base.to_owned()];
    }
    if let Some(base) = word.strip_suffix('y')
        && !base.ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        return vec![format!("{base}ies"), format!("{base}ied")];
    }
    let stem = word.strip_suffix('e').unwrap_or(word);
    vec![
        format!("{word}s"),
        format!("{stem}ed"),
        format!("{stem}ing"),
    ]
}

impl Query {
    pub fn new(query: &str, tokens: &[String], tokenize: Tokenize) -> Self {
        let mut forms = HashMap::new();
        let mut words = Vec::new();
        let mut count = 0;
        for word in tokens.iter().filter(|w| !super::common(w)).take(TERMS) {
            if forms.contains_key(word) {
                continue;
            }
            let bit = 1u128 << count;
            count += 1;
            for form in std::iter::once(word.clone()).chain(inflections(word)) {
                if let std::collections::hash_map::Entry::Vacant(entry) = forms.entry(form) {
                    words.push(entry.key().clone());
                    entry.insert(bit);
                }
            }
        }
        const QUANTITIES: &[&str] = &[
            "many", "much", "size", "limit", "limits", "maximum", "minimum", "time", "minutes",
            "seconds", "hours", "days", "mib", "gib", "多少", "幾個", "最多", "最少", "上限",
            "限制", "數量", "大小", "整數", "容量",
        ];
        let quantities = tokens.iter().any(|w| QUANTITIES.contains(&w.as_str()));
        let words = if words.is_empty() || crate::keyword::query_has_filename_shape(query) {
            query.to_owned()
        } else {
            words.join(" ")
        };
        Self {
            words,
            forms,
            count,
            tokenize,
            quantities,
        }
    }

    fn matches(&self, text: &str) -> u128 {
        (self.tokenize)(text)
            .iter()
            .filter_map(|t| self.forms.get(t))
            .fold(0, |bits, bit| bits | bit)
    }

    pub fn strong_words(&self, text: &str, heading: &str, path: &str) -> bool {
        if self.count < 2 {
            // A single term may also have matched the document title carried
            // by the index, or part of a filename.
            return self.count == 1;
        }
        let matches = self.matches(text) | self.matches(heading) | self.matches(path);
        matches.count_ones() >= self.count.div_ceil(4).clamp(2, 4)
    }

    pub fn excerpt<'a>(&self, text: &'a str, budget: usize) -> (&'a str, i64) {
        let width = budget.clamp(crate::keyword::MAX_SNIPPET_BYTES, WINDOW);
        // A window can straddle short lines, including table headers and
        // values. Long paragraphs also admit starts inside a line.
        let mut best = ((0, 0, false), "", 0);
        let mut start = 0;
        while start < text.len() {
            let end = text.floor_char_boundary((start + width).min(text.len()));
            let window = &text[start..end];
            let mut score = self.matches(window).count_ones() * 10;
            if self.quantities {
                let numbers = window
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|s| !s.is_empty())
                    .take(4)
                    .count();
                score += numbers as u32 * 3;
                if [" MiB", " GiB", " KiB", "至多", "最多", "at most", "up to"]
                    .iter()
                    .any(|s| window.contains(s))
                {
                    score += 10;
                }
            }
            // Break equal coverage toward a match with room for the rest
            // of its sentence (especially the unit following a number).
            let lead = &window[..window.floor_char_boundary(width.min(window.len()) / 2)];
            let score = (
                score,
                self.matches(lead).count_ones(),
                score > 0 && end == text.len(),
            );
            if start == 0 || score > best.0 {
                best = (score, window, start);
            }
            if end == text.len() {
                break;
            }
            let step = width / 4;
            let next = text.ceil_char_boundary(start + step);
            start = text[start..next]
                .rfind('\n')
                .map_or(next, |i| start + i + 1);
        }
        let offset = best.2 + best.1.len() - best.1.trim_start().len();
        let skipped = text[..offset].bytes().filter(|&b| b == b'\n').count();
        (best.1.trim(), skipped as i64)
    }
}
