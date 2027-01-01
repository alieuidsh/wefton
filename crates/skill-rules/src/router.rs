//! Rank skills against a task by shared words (BM25), best first.
use std::collections::{HashMap, HashSet};

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;
const NAME_WEIGHT: usize = 3;
const PURPOSE_WEIGHT: usize = 2;
/// A task that says every part of a skill's name means that skill.
const NAME_BOOST: f64 = 10.0;
const STOPWORDS: [&str; 39] = [
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "for", "with", "is", "are", "it",
    "this", "that", "how", "what", "when", "where", "which", "please", "help", "me", "my", "need",
    "want", "using", "use", "的", "了", "和", "是", "在", "有", "我", "要", "請", "協助",
];

/// Lower-case words and single Chinese characters, without the stop words.
pub fn tokenize(text: &str) -> Vec<String> {
    let lowered = text.to_lowercase();
    let mut tokens: Vec<String> = Vec::new();
    let mut run = String::new();
    for ch in lowered.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            run.push(ch);
            continue;
        }
        if !run.is_empty() {
            tokens.push(std::mem::take(&mut run));
        }
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            tokens.push(ch.to_string());
        }
    }
    if !run.is_empty() {
        tokens.push(run);
    }
    tokens.retain(|token| !STOPWORDS.contains(&token.as_str()));
    tokens
}

/// The places in `skills` (name, purpose) that share a word with `query`,
/// best first; equal scores go by name.
pub fn rank(skills: &[(&str, &str)], query: &str) -> Vec<usize> {
    let asked = tokenize(query);
    let docs: Vec<Vec<String>> = skills
        .iter()
        .map(|(name, purpose)| {
            let mut words = Vec::new();
            for (text, weight) in [(name, NAME_WEIGHT), (purpose, PURPOSE_WEIGHT)] {
                let tokens = tokenize(text);
                for _ in 0..weight {
                    words.extend(tokens.iter().cloned());
                }
            }
            words
        })
        .collect();
    let mut ranked: Vec<(usize, f64)> = bm25(&asked, &docs)
        .into_iter()
        .enumerate()
        .map(|(at, score)| (at, score + name_boost(skills[at].0, &asked)))
        .filter(|(_, score)| *score > 0.0)
        .collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| skills[a.0].0.cmp(skills[b.0].0))
    });
    ranked.into_iter().map(|(at, _)| at).collect()
}

fn bm25(asked: &[String], docs: &[Vec<String>]) -> Vec<f64> {
    let count = docs.len() as f64;
    let mut doc_freq: HashMap<&str, usize> = HashMap::new();
    for doc in docs {
        for term in doc.iter().map(String::as_str).collect::<HashSet<_>>() {
            *doc_freq.entry(term).or_insert(0) += 1;
        }
    }
    let total: usize = docs.iter().map(Vec::len).sum();
    let average = (total as f64 / count.max(1.0)).max(1.0);
    let terms: HashSet<&str> = asked.iter().map(String::as_str).collect();
    docs.iter()
        .map(|doc| {
            let norm = BM25_K1 * (1.0 - BM25_B + BM25_B * doc.len() as f64 / average);
            let mut parts: Vec<f64> = terms
                .iter()
                .filter_map(|term| {
                    let freq = doc.iter().filter(|word| word == term).count() as f64;
                    let df = *doc_freq.get(term)? as f64;
                    let idf = (1.0 + (count - df + 0.5) / (df + 0.5)).ln();
                    Some(idf * (freq * (BM25_K1 + 1.0)) / (freq + norm))
                })
                .collect();
            // The same sum whatever order the set gives.
            parts.sort_by(f64::total_cmp);
            parts.iter().sum()
        })
        .collect()
}

fn name_boost(name: &str, asked: &[String]) -> f64 {
    // Use the same words on both sides. Otherwise the discarded "to"
    // makes it impossible to match the whole name "pdf-to-text".
    let parts = tokenize(name);
    let said = !parts.is_empty() && parts.iter().all(|part| asked.contains(part));
    if said { NAME_BOOST } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_in_both_languages_without_stop_words() {
        assert_eq!(
            tokenize("Use the PDF-Tables 請審查 v2"),
            ["pdf", "tables", "審", "查", "v2"]
        );
    }

    #[test]
    fn the_best_match_comes_first_and_no_match_stays_out() {
        let skills = [
            ("recipes", "cooks soup"),
            ("tables", "reads tables from pdf files"),
            ("pdf-tables", "assembles things"),
            ("reports", "writes a report with tables"),
        ];
        // The whole name was said, then the more words shared the better.
        assert_eq!(rank(&skills, "take the pdf tables out"), [2, 1, 3]);
        assert!(rank(&skills, "").is_empty() && rank(&[], "pdf").is_empty());
        assert!(rank(&skills, "unrelated words").is_empty());
    }

    #[test]
    fn skill_name_with_a_stop_word_can_match_in_full() {
        let skills = [
            ("pdf", "Handles pdf and images"),
            ("pdf-to-text", "Converts reports"),
        ];
        assert_eq!(rank(&skills, "PDF-to-text"), [1, 0]);
        assert_eq!(rank(&skills, "please use pdf to text"), [1, 0]);
        assert!(rank(&[("how-to", "instructions")], "please read").is_empty());
    }

    #[test]
    fn equal_scores_go_by_name() {
        let skills = [("b", "same words"), ("a", "same words")];
        assert_eq!(rank(&skills, "same"), [1, 0]);
    }
}
