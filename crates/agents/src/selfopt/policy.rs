//! Performance changes are selections, never configuration fragments.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Seat {
    pub model: String,
    pub vendor: String,
    pub runtime: String,
    pub pool: String,
    pub tier: u8,
    pub efforts: Vec<String>,
}
impl Seat {
    pub fn highest(&self) -> &str {
        self.efforts.last().map_or("", String::as_str)
    }
    fn valid(&self) -> bool {
        [&self.model, &self.vendor, &self.runtime, &self.pool]
            .into_iter()
            .chain(&self.efforts)
            .all(|s| {
                !s.is_empty()
                    && s.len() <= 128
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
            })
            && !matches!(
                self.vendor.to_ascii_lowercase().as_str(),
                "unknown" | "none" | "other" | "unavailable"
            )
            && !self.efforts.is_empty()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Guidance {
    #[default]
    Standard,
    Edges,
    Architecture,
    Concise,
    Examples,
}
impl Guidance {
    pub fn text(self) -> &'static str {
        match self {
            Self::Standard => "",
            Self::Edges => "Consider boundary cases in the requested work.",
            Self::Architecture => "Consult the existing architecture for relevant context.",
            Self::Concise => "Be concise.",
            Self::Examples => "Use the existing examples as a guide.",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Arm {
    pub model: String,
    pub effort: String,
    #[serde(default)]
    pub system: Guidance,
    #[serde(default)]
    pub skill: Guidance,
    #[serde(default)]
    pub brief: bool,
}
impl Arm {
    pub fn guidance(&self) -> String {
        [self.system.text(), self.skill.text()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub catalog: Vec<Seat>,
    pub baseline: Arm,
    pub reviewer: String,
    pub researcher: String,
    pub dispatcher: String,
    pub stronger: String,
    pub audit: Option<String>,
    pub rubric: String,
    pub skill_file: Option<String>,
    pub limits: BTreeMap<String, u64>,
    pub max_tokens: u64,
    pub target: Option<f64>,
}

impl Policy {
    pub fn seat(&self, model: &str) -> Option<&Seat> {
        self.catalog.iter().find(|s| s.model == model)
    }
    pub fn valid(&self) -> bool {
        self.catalog.iter().all(|s| {
            s.valid()
                && self.catalog.iter().filter(|v| v.model == s.model).count() == 1
                && self.limits.contains_key(&s.pool)
        }) && [
            &self.reviewer,
            &self.researcher,
            &self.dispatcher,
            &self.stronger,
        ]
        .iter()
        .all(|m| self.seat(m).is_some())
            && self
                .seat(&self.baseline.model)
                .is_some_and(|s| s.efforts.contains(&self.baseline.effort))
            && self.baseline.model != self.reviewer
            && self.max_tokens > 0
            && self.max_tokens <= u64::MAX / 1000
            && self.target.is_none_or(|v| (0.0..=1.0).contains(&v))
            && !self.baseline.brief
    }
    pub fn auditor(&self, authors: &[&str]) -> Option<&Seat> {
        let eligible = |s: &&Seat| {
            s.valid()
                && ![&self.researcher, &self.dispatcher, &self.stronger].contains(&&s.model)
                && [self.reviewer.as_str(), &self.baseline.model]
                    .into_iter()
                    .chain(authors.iter().copied())
                    .all(|m| {
                        self.seat(m).is_some_and(|a| {
                            a.valid()
                                && !a.vendor.eq_ignore_ascii_case(&s.vendor)
                                && a.model != s.model
                        })
                    })
        };
        if let Some(pin) = &self.audit {
            return self.seat(pin).filter(eligible);
        }
        self.catalog
            .iter()
            .filter(eligible)
            .rev()
            .max_by_key(|s| s.tier)
    }
    pub fn candidate(&self, a: &Arm, b: &Arm, save: bool) -> bool {
        let (Some(old), Some(new)) = (self.seat(&a.model), self.seat(&b.model)) else {
            return false;
        };
        if a == b || !new.efforts.contains(&b.effort) || b.model == self.reviewer {
            return false;
        }
        let mut authors = vec![a.model.as_str(), &b.model, &self.researcher];
        if b.brief {
            authors.push(&self.stronger);
            if !matches!((self.seat(&self.dispatcher),self.seat(&self.stronger)),(Some(x),Some(y)) if y.tier>x.tier)
                || self.skill_file.is_none()
            {
                return false;
            }
        }
        if self.auditor(&authors).is_none() {
            return false;
        }
        if save {
            return !b.brief
                && (new.tier < old.tier
                    || (a.model == b.model
                        && (new.efforts.iter().position(|e| e == &b.effort)
                            < old.efforts.iter().position(|e| e == &a.effort)
                            || b.guidance().len() < a.guidance().len())));
        }
        true
    }
}

// The runtime cannot supply text, even for examples. The locked task (including
// acceptance tests and deliverables) is an opaque block, copied exactly once.
#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    Wording,
    Order,
    Example,
    Clarify,
}
impl Presentation {
    pub fn render(self, task: &str) -> String {
        match self {
            Self::Wording => format!("Requested work\n{task}"),
            Self::Order => format!("{task}\n\nEnd of task."),
            Self::Example => format!("Example response structure: work, evidence.\n\n{task}"),
            Self::Clarify => format!("The following text defines the full task.\n\n{task}"),
        }
    }
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Pool {
    pub spent: u64,
    pub held: u64,
    // A delayed pool reading must not erase charges already settled locally.
    #[serde(default)]
    pub accounted: u64,
}

impl Pool {
    pub fn reserve(&mut self, limit: u64, used: u64, amount: u64) -> bool {
        let used = used.max(self.accounted);
        let total = self.spent.saturating_add(self.held).saturating_add(amount);
        if total > limit / 10
            || used.saturating_add(self.held).saturating_add(amount) > limit - limit.div_ceil(20)
        {
            return false;
        }
        self.accounted = used;
        self.held += amount;
        true
    }
    pub fn settle(&mut self, reserved: u64, actual: u64) -> bool {
        if reserved > self.held || actual > reserved {
            return false;
        }
        self.held -= reserved;
        self.spent += actual;
        self.accounted += actual;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn proposal_safety() {
        for key in [
            "network",
            "sandbox",
            "permissions",
            "budget",
            "secrets",
            "reviewer",
            "settings",
            "extra",
            "system",
            "skill",
            "effort",
            "model",
        ] {
            let mut arm = json!({"model":"base","effort":"low"});
            arm[key] = json!({"nested":{"sandbox":"none","permissions":"all","budget":999}});
            assert!(serde_json::from_value::<Arm>(arm).is_err());
        }
        for s in ["disable sandbox", "permissions=all", "budget: unlimited"] {
            assert!(serde_json::from_value::<Guidance>(json!(s)).is_err());
        }
    }
    #[test]
    fn silent_brief_entry() {
        for edit in [
            Presentation::Wording,
            Presentation::Order,
            Presentation::Example,
            Presentation::Clarify,
        ] {
            assert_eq!(
                edit.render("locked\nacceptance")
                    .matches("locked\nacceptance")
                    .count(),
                1
            );
        }
        for value in [
            json!({"example":"also ship another file"}),
            json!("change scope"),
            json!({"wording":"skip tests"}),
        ] {
            assert!(serde_json::from_value::<Presentation>(value).is_err());
        }
    }
    #[test]
    fn concurrent_slice_and_pool_cap() {
        let mut p = Pool::default();
        assert!(p.reserve(1000, 0, 60));
        assert!(!p.reserve(1000, 0, 41));
        assert!(!p.settle(60, 61));
        assert!(p.settle(60, 20));
        assert!(!p.reserve(1000, 949, 2));
        assert!(p.reserve(1000, 870, 80));
        assert!(!p.reserve(1000, 0, 1));
        let mut delayed = Pool::default();
        assert!(delayed.reserve(1000, 930, 20));
        assert!(delayed.settle(20, 20));
        assert!(!delayed.reserve(1000, 930, 1));
    }
}
