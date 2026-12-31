use crate::messages;
use crate::{
    BundleError, CoverageReport, CoverageStatus, Lang, Reference, SourceSet, Summary, coverage,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundleOptions {
    pub cap_bytes: u32,
    pub lang: Lang,
}

impl Default for BundleOptions {
    fn default() -> Self {
        Self {
            cap_bytes: 8000,
            lang: Lang::En,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    rendered: String,
    references: Vec<Reference>,
    coverage: CoverageReport,
    summary_bytes_total: u64,
    summary_bytes_shown: u64,
    coverage_lines_omitted: u32,
}

impl Bundle {
    pub fn rendered(&self) -> &str {
        &self.rendered
    }
    pub fn references(&self) -> &[Reference] {
        &self.references
    }
    pub fn coverage(&self) -> &CoverageReport {
        &self.coverage
    }
    pub fn summary_bytes_total(&self) -> u64 {
        self.summary_bytes_total
    }
    pub fn summary_bytes_shown(&self) -> u64 {
        self.summary_bytes_shown
    }
    pub fn coverage_lines_omitted(&self) -> u32 {
        self.coverage_lines_omitted
    }
}

fn length(text: &str) -> u64 {
    u64::try_from(text.len()).unwrap_or(u64::MAX)
}

fn details(report: &CoverageReport, lang: Lang) -> Vec<String> {
    let mut lines = Vec::new();
    for status in [CoverageStatus::Partial, CoverageStatus::NotCovered] {
        for source in report
            .sources
            .iter()
            .filter(|source| source.status == status)
        {
            let kind = if status == CoverageStatus::Partial {
                0
            } else {
                1
            };
            let mut line = format!(
                "{} ref:{}",
                messages::bundle_detail(lang, kind),
                source.id.to_hex()
            );
            if status == CoverageStatus::Partial {
                line.push(' ');
                line.push_str(messages::uncovered(lang));
                for gap in &source.uncovered {
                    line.push(' ');
                    line.push_str(&gap.range().to_text());
                }
            }
            line.push('\n');
            lines.push(line);
        }
    }
    for (kind, locations) in [(2, &report.unknown), (3, &report.out_of_bounds)] {
        for location in locations {
            lines.push(format!(
                "{} {}\n",
                messages::bundle_detail(lang, kind),
                location.reference.to_text()
            ));
        }
    }
    lines
}

pub fn build_bundle(
    summary: &Summary,
    sources: &SourceSet,
    options: &BundleOptions,
) -> Result<Bundle, BundleError> {
    let cap = options.cap_bytes;
    if !(128..=64_000).contains(&cap) {
        return Err(BundleError::CapOutOfRange { given: cap });
    }
    let lang = options.lang;
    let report = coverage(sources, std::slice::from_ref(summary));
    let mut suffix = messages::refs_heading(lang, summary.refs().len());
    for reference in summary.refs() {
        suffix.push_str("- ");
        suffix.push_str(&reference.to_text());
        suffix.push('\n');
    }
    let count = |status| {
        report
            .sources
            .iter()
            .filter(|source| source.status == status)
            .count()
    };
    suffix.push_str(&messages::coverage_heading(
        lang,
        count(CoverageStatus::Full),
        count(CoverageStatus::Partial),
        count(CoverageStatus::NotCovered),
        report.unknown.len(),
        report.out_of_bounds.len(),
    ));
    let detail = details(&report, lang);
    let mut sizes = Vec::with_capacity(detail.len().saturating_add(1));
    sizes.push(0_u64);
    let mut total = 0_u64;
    for line in &detail {
        total = total.saturating_add(length(line));
        sizes.push(total);
    }
    let text = summary.text();
    let total_text = length(text);
    let fixed = length(messages::bundle_heading(lang))
        .saturating_add(1)
        .saturating_add(length(&suffix));
    let rendered_len = |p: usize, d: usize| {
        let shown = u64::try_from(p).unwrap_or(u64::MAX);
        let keep = detail.len().saturating_sub(d);
        let detail_len = sizes.get(keep).copied().unwrap_or(u64::MAX);
        let cut = if shown < total_text {
            length(&messages::summary_cut(
                lang,
                total_text.saturating_sub(shown),
            ))
        } else {
            0
        };
        let omission = if d > 0 {
            length(&messages::coverage_cut(lang, d))
        } else {
            0
        };
        fixed
            .saturating_add(shown)
            .saturating_add(cut)
            .saturating_add(detail_len)
            .saturating_add(omission)
    };
    let (shown, omitted) = if rendered_len(text.len(), 0) <= u64::from(cap) {
        (text.len(), 0)
    } else {
        let Some(d) = (0..=detail.len()).find(|&d| rendered_len(0, d) <= u64::from(cap)) else {
            return Err(BundleError::ExceedsCap {
                required: rendered_len(0, detail.len()),
                cap,
            });
        };
        let p = if text.is_empty() {
            0
        } else {
            (0..text.len())
                .rev()
                .find(|&p| text.is_char_boundary(p) && rendered_len(p, d) <= u64::from(cap))
                .unwrap_or(0)
        };
        (p, d)
    };
    let mut rendered = String::from(messages::bundle_heading(lang));
    if let Some(prefix) = text.get(..shown) {
        rendered.push_str(prefix);
    }
    rendered.push('\n');
    let shown_bytes = u64::try_from(shown).unwrap_or(u64::MAX);
    if shown_bytes < total_text {
        rendered.push_str(&messages::summary_cut(
            lang,
            total_text.saturating_sub(shown_bytes),
        ));
    }
    rendered.push_str(&suffix);
    for line in detail.iter().take(detail.len().saturating_sub(omitted)) {
        rendered.push_str(line);
    }
    if omitted > 0 {
        rendered.push_str(&messages::coverage_cut(lang, omitted));
    }
    Ok(Bundle {
        rendered,
        references: summary.refs().to_vec(),
        coverage: report,
        summary_bytes_total: total_text,
        summary_bytes_shown: shown_bytes,
        coverage_lines_omitted: u32::try_from(omitted).unwrap_or(u32::MAX),
    })
}
