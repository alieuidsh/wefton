use super::stats::wilson;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const CLASSES: [&str; 13] = [
    "test-weak",
    "edge-case",
    "doc-mismatch",
    "process",
    "spec-gap",
    "brief-gap",
    "scope/authz",
    "budget",
    "reviewer-error",
    "stale-base",
    "map",
    "other",
    "gate",
];

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Window {
    pub n: u64,
    pub passes: u64,
    pub classes: [u64; CLASSES.len()],
    pub evidence: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Hold,
    Gate,
    Dispersed,
    Quality(&'static str),
    Save,
}

impl Window {
    pub fn add(&mut self, event: &str, pass: bool, blocking: &[String]) {
        self.n += 1;
        self.evidence.push(event.into());
        if pass {
            self.passes += 1;
            return;
        }
        let mut seen = BTreeSet::new();
        for cause in blocking {
            let index = match cause.as_str() {
                "compile" | "lint" | "test" | "precheck" | "fmt" => CLASSES.len() - 1,
                class => CLASSES
                    .iter()
                    .position(|s| *s == class)
                    .unwrap_or(CLASSES.len() - 2),
            };
            if seen.insert(index) {
                self.classes[index] += 1;
            }
        }
    }

    pub fn action(&self, low: f64, high: f64, confirmed: bool) -> Action {
        let failures = self.n - self.passes;
        let (lower, upper) = wilson(self.n, self.passes);
        if (self.n >= 8 && upper < low) || failures >= 8 {
            // "other" holds every cause without a name: it says nothing about
            // what to change, so it is never the common cause.
            let named = || {
                CLASSES
                    .iter()
                    .zip(self.classes)
                    .filter(|(class, _)| **class != "other")
            };
            let largest = named().map(|(_, count)| count).max().unwrap_or(0);
            if largest < 3 || largest * 10 < failures * 3 {
                return Action::Dispersed;
            }
            match named().find(|(_, count)| *count == largest) {
                Some((&"gate", _)) if largest > failures / 2 => Action::Gate,
                Some((&"gate", _)) | None => Action::Dispersed,
                Some((&class, _)) => Action::Quality(class),
            }
        } else if self.n >= 8 && lower > high && confirmed {
            Action::Save
        } else {
            Action::Hold
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
pub enum Audit {
    Skipped,
    Pending,
    Confirmed,
    Disagree,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Review {
    pub pass: bool,
    pub blocking: usize,
    pub audit: Audit,
}

fn agreement(rows: &[Review]) -> Option<(usize, usize)> {
    let (mut good, mut total) = (0, 0);
    for row in rows {
        match row.audit {
            Audit::Skipped => continue,
            Audit::Pending => return None,
            Audit::Confirmed => good += 1,
            Audit::Disagree => {}
        }
        total += 1;
    }
    (total > 0).then_some((good, total))
}

fn freeze(rows: &[Review]) -> bool {
    if rows.len() != 80 {
        return false;
    }
    let (old, new) = rows.split_at(40);
    let fails = |r: &[Review]| r.iter().filter(|v| !v.pass).count();
    let blocks = |r: &[Review]| {
        r.iter()
            .filter(|v| !v.pass)
            .map(|v| v.blocking)
            .sum::<usize>()
    };
    let (a, b) = (fails(old), fails(new));
    b < a
        && ((b > 0 && blocks(new) * a < blocks(old) * b)
            || matches!((agreement(old),agreement(new)),(Some((p,x)),Some((q,y))) if q*x<p*y))
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Monitor {
    pub recent: Vec<Review>,
    pub ordinal: u64,
    pub reduced: bool,
    pub blocked: bool,
    pub frozen: bool,
}
impl Monitor {
    pub fn agreement(&self) -> Option<(usize, usize)> {
        agreement(&self.recent[self.recent.len().saturating_sub(40)..])
    }
    pub fn confirmed(&self) -> bool {
        self.agreement().is_some_and(|(k, n)| 20 * k >= 19 * n)
    }
    pub fn select(&mut self, funded: bool) -> bool {
        self.ordinal += 1;
        self.reduced = !funded;
        self.ordinal.is_multiple_of(if funded { 5 } else { 20 })
    }
    pub fn record(&mut self, row: Review) {
        self.recent.push(row);
        if self.recent.len() > 80 {
            self.recent.remove(0);
        }
        if self.agreement().is_some() {
            self.blocked = !self.confirmed();
        }
        self.frozen |= freeze(&self.recent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_trigger() {
        let mut w = Window::default();
        for _ in 0..7 {
            w.add(
                "",
                false,
                &["brief-gap".into(), "brief-gap".into(), "edge-case".into()],
            );
        }
        assert_eq!(w.action(0.6, 0.85, false), Action::Hold);
        w.add("", false, &[]);
        assert_eq!(w.classes[5], 7);
        assert_eq!(w.action(0., 0.85, true), Action::Quality("edge-case"));
        w.classes = [0; 13];
        assert_eq!(w.action(0.6, 0.85, true), Action::Dispersed);
        let mut w = Window::default();
        for _ in 0..17 {
            w.add("", true, &[]);
        }
        assert_eq!(w.action(0.6, 0.85, true), Action::Save);
        assert_eq!(w.action(0.7, 0.90, true), Action::Hold);
        assert_eq!(w.action(0.6, wilson(17, 17).0, true), Action::Hold);
        assert_eq!(w.action(0.6, 0.85, false), Action::Hold);
        let mut w = Window::default();
        for i in 0..8 {
            w.add("", i == 0, &["lint".into()]);
        }
        assert_eq!(w.action(wilson(8, 1).1, 0.85, false), Action::Hold);
        assert_eq!(w.action(0.6, 0.85, false), Action::Gate);
    }
    #[test]
    fn unnamed_failures_neither_trigger_nor_hide_a_named_cause() {
        let mut window = Window::default();
        for _ in 0..8 {
            window.add("", false, &["unlisted".into()]);
        }
        assert_eq!(window.action(0.6, 0.85, false), Action::Dispersed);
        for _ in 0..4 {
            window.add("", false, &["edge-case".into()]);
        }
        assert_eq!(
            window.action(0.6, 0.85, false),
            Action::Quality("edge-case")
        );
    }

    #[test]
    fn audit_freeze() {
        let mut m = Monitor::default();
        for i in 1..=20 {
            assert_eq!(m.select(i <= 5), i == 5 || i == 20);
        }
        for i in 0..80 {
            m.record(Review {
                pass: i % 40 < if i < 40 { 10 } else { 15 },
                blocking: if i < 40 { 2 } else { 1 },
                audit: Audit::Pending,
            });
        }
        assert!(m.frozen);
        assert_eq!(m.agreement(), None);
        for row in &mut m.recent {
            row.blocking = 1;
        }
        assert!(!freeze(&m.recent));
        for row in &mut m.recent {
            row.audit = if row.pass {
                Audit::Confirmed
            } else {
                Audit::Skipped
            };
        }
        assert!(!freeze(&m.recent));
        m.recent[41].audit = Audit::Disagree;
        assert!(freeze(&m.recent));
        assert!(!m.confirmed());
    }
}
