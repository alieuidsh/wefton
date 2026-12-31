use crate::{Hit, Lang, SourceSet, messages, snippet};

pub(crate) fn render(
    hits: &mut Vec<Hit>,
    sources: &SourceSet,
    terms: &[String],
    budget: usize,
    lang: Lang,
) -> (String, u32) {
    let total = hits.len();
    let mut output = String::new();
    let mut shown = 0_usize;
    for (position, hit) in hits.iter_mut().enumerate() {
        let header = format!(
            "#{} {} score={}\n",
            hit.rank,
            hit.reference.to_text(),
            hit.score
        );
        let minimal = snippet::minimal(sources, &hit.reference, lang);
        let reserve = messages::footer(lang, total.saturating_sub(position.saturating_add(1)));
        let needed = output
            .len()
            .saturating_add(header.len())
            .saturating_add(minimal.len())
            .saturating_add(reserve.len());
        if needed > budget {
            break;
        }
        let allowance = budget
            .saturating_sub(output.len())
            .saturating_sub(header.len())
            .saturating_sub(reserve.len());
        hit.snippet = snippet::choose(sources, &hit.reference, terms, lang, allowance, minimal);
        output.push_str(&header);
        output.push_str(&hit.snippet);
        shown = shown.saturating_add(1);
    }
    let omitted = total.saturating_sub(shown);
    hits.truncate(shown);
    output.push_str(&messages::footer(lang, omitted));
    (output, u32::try_from(omitted).unwrap_or(u32::MAX))
}
