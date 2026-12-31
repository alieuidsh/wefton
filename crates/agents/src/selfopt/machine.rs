use super::{
    policy::Arm,
    stats::{Row, Score},
    trigger::{Monitor, Window},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Scope {
    pub window: Window,
    pub monitor: Monitor,
    pub seen: BTreeSet<String>,
    pub trials: Vec<Trial>,
    pub history: Vec<serde_json::Value>,
    pub routes: BTreeMap<String, Route>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Route {
    pub revision: usize,
    pub step: u8,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Trial {
    pub revision: usize,
    pub parent: usize,
    pub cause: String,
    pub save: bool,
    pub a: Arm,
    pub b: Arm,
    pub rows: Vec<[Row; 2]>,
    pub seals: Vec<String>,
    pub entry: Option<Score>,
    pub bar: f64,
    pub share: u8,
    pub production: Vec<bool>,
    pub prefix: Vec<bool>,
    pub forward: f64,
    pub loss: f64,
    pub started: u64,
    pub skill_hash: Option<String>,
    pub adopted: u64,
    pub dispatched: u64,
    pub reminded: bool,
}

impl Trial {
    pub fn new(a: Arm, b: Arm, cause: &str, save: bool, started: u64) -> Self {
        Self {
            a,
            b,
            cause: cause.into(),
            save,
            started,
            revision: 0,
            parent: 0,
            rows: vec![],
            seals: vec![],
            entry: None,
            bar: 0.,
            share: 0,
            production: vec![],
            prefix: vec![],
            forward: 0.,
            loss: 0.,
            skill_hash: None,
            adopted: 0,
            dispatched: 0,
            reminded: false,
        }
    }
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({"revision":self.revision,"parent":self.parent,"cause":self.cause,"cost_down":self.save,
            "a":self.a,"b":self.b,"share":self.share,"scores":Score::paired(&self.rows),
            "production_probability":self.forward,"production_rollback":self.loss,"entry_bar":self.bar,
            "step_reviews":self.prefix.len(),"rolling_reviews":self.production.len()})
    }
}

pub fn bucket(domain: &str, key: &str) -> u8 {
    let digest = wefton_foundation::sha256_hex(format!("20261123/{domain}/{key}").as_bytes());
    (u64::from_str_radix(&digest[..16], 16).unwrap() % 100) as u8
}

impl Scope {
    pub fn route(&self, key: &str) -> Route {
        let Some(t) = self.trials.last() else {
            return Route::default();
        };
        if bucket("allocation", key) < t.share {
            Route {
                revision: t.revision,
                step: t.share,
            }
        } else {
            Route {
                revision: t.parent,
                step: 100,
            }
        }
    }
    pub fn current(&self, base: &Arm) -> Arm {
        self.trials
            .last()
            .filter(|t| t.share == 100)
            .map_or_else(|| base.clone(), |t| t.b.clone())
    }
    pub fn busy(&self) -> bool {
        self.trials.last().is_some_and(|t| t.share < 100)
    }
    pub fn begin(&mut self, mut trial: Trial, now: u64) {
        trial.parent = self.trials.last().map_or(0, |t| t.revision);
        trial.revision = self.history.len() + 1;
        self.trials.push(trial);
        self.note("EVALUATING", "approved", now);
    }
    pub fn note(&mut self, state: &str, reason: &str, now: u64) {
        let trial = self.trials.last().map(Trial::snapshot);
        self.history.push(serde_json::json!({"state":state,"reason":reason,"at":now,"trial":trial,"actor":"optimizer"}));
    }
    pub fn end(&mut self, state: &str, reason: &str, now: u64) {
        self.note(state, reason, now);
        self.trials.pop();
        self.window = Window::default();
    }
    pub fn pair(&mut self, seal: String, rows: [Row; 2], now: u64) {
        let Some(t) = self.trials.last_mut() else {
            return;
        };
        if t.seals.contains(&seal) || t.rows.len() >= 80 {
            return;
        }
        t.seals.push(seal);
        t.rows.push(rows);
        let score = Score::paired(&t.rows);
        if score.worse >= 0.90 {
            self.end("ROLLED-BACK", "paired_loss", now);
            return;
        }
        if t.share == 0
            && !self.monitor.frozen
            && !(t.save && self.monitor.blocked)
            && let Some(bar) = score.entry(t.save)
        {
            t.entry = Some(score);
            t.bar = bar;
            t.share = 50;
            self.note("ROLLOUT-50", "paired_gain", now);
            self.window = Window::default();
            return;
        }
        self.cap(now);
    }
    pub fn cap(&mut self, now: u64) {
        if self
            .trials
            .last()
            .is_some_and(|t| t.share < 100 && t.rows.len() >= 80)
        {
            self.end("INCONCLUSIVE", "pair_limit", now);
        }
    }
    // A task stays attributed to its dispatch revision, including a parent
    // still serving traffic during the evaluation of its successor.
    pub fn production(&mut self, route: &Route, pass: bool, now: u64) {
        if let Some(i) = self
            .trials
            .iter()
            .position(|t| t.revision == route.revision && t.share > 0)
        {
            let last = i + 1 == self.trials.len();
            let t = &mut self.trials[i];
            if t.production.len() == 40 {
                t.production.remove(0);
            }
            t.production.push(pass);
            if route.step == t.share && t.prefix.len() < 4 {
                t.prefix.push(pass)
            }
            (t.forward, t.loss) = t.entry.as_ref().unwrap().production(&t.production, t.save);
            let first = t.prefix == [false; 4];
            if first || t.loss >= 0.90 {
                while self.trials.len() > i + 1 {
                    self.end("UNVERIFIED", "parent_changed", now);
                }
                self.end(
                    "ROLLED-BACK",
                    if first { "first_four" } else { "rolling_loss" },
                    now,
                );
                return;
            }
            if last
                && t.share < 100
                && t.prefix.len() == 4
                && t.forward >= t.bar
                && !self.monitor.frozen
                && !(t.save && self.monitor.blocked)
            {
                t.prefix.clear();
                t.share = if t.share == 50 { 80 } else { 100 };
                let full = t.share == 100;
                let update = full && t.b.brief;
                if full {
                    t.adopted = now;
                }
                self.note(
                    if full { "ADOPTED" } else { "ROLLOUT-80" },
                    "production_gain",
                    now,
                );
                if update {
                    self.note("UPDATE-SKILL", "brief", now);
                }
                self.window = Window::default();
                return;
            }
        }
        self.cap(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trial(save: bool) -> Scope {
        let a: Arm = serde_json::from_str(r#"{"model":"base","effort":"low"}"#).unwrap();
        let mut b = a.clone();
        b.effort = "high".into();
        let mut s = Scope::default();
        s.begin(Trial::new(a, b, "test", save, 0), 0);
        s
    }
    const WIN: [Row; 2] = [
        Row {
            pass: false,
            merged: true,
            tokens: 100,
        },
        Row {
            pass: true,
            merged: true,
            tokens: 80,
        },
    ];
    fn wins(s: &mut Scope, n: usize) {
        for i in 0..n {
            s.pair(i.to_string(), WIN, 0);
        }
    }
    #[test]
    fn decide_activate_revert() {
        let mut s = trial(true);
        wins(&mut s, 39);
        assert_eq!(s.trials[0].share, 0);
        s.monitor.blocked = true;
        wins(&mut s, 40);
        assert_eq!(s.trials[0].rows.len(), 40);
        assert_eq!(s.trials[0].share, 0);
        s.monitor.blocked = false;
        s.pair("next".into(), WIN, 0);
        assert_eq!(s.trials[0].share, 50);
        s.monitor.blocked = true;
        for _ in 0..5 {
            s.production(
                &Route {
                    revision: 1,
                    step: 50,
                },
                true,
                0,
            );
        }
        assert_eq!(s.trials[0].share, 50);
        let mut s = trial(true);
        s.monitor.blocked = true;
        wins(&mut s, 80);
        assert!(!s.busy());
        assert_eq!(s.history.last().unwrap()["state"], "INCONCLUSIVE");
    }
    #[test]
    fn thompson_entry() {
        let mut s = trial(false);
        wins(&mut s, 2);
        for step in [50, 80, 100] {
            let r = Route { revision: 1, step };
            for _ in 0..3 {
                s.production(&r, step != 100, 0);
            }
            s = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
            assert_eq!(s.trials[0].share, step);
            s.production(&r, step != 100, 0);
        }
        assert!(s.trials.is_empty());
        assert_eq!(s.history.last().unwrap()["reason"], "first_four");
    }
    #[test]
    fn successor_invalidated_when_parent_rolls_back() {
        let mut s = trial(false);
        wins(&mut s, 2);
        assert_eq!(s.trials[0].share, 50);
        for step in [50, 80] {
            for _ in 0..4 {
                s.production(&Route { revision: 1, step }, true, 0);
            }
        }
        assert_eq!(s.trials[0].share, 100);
        let a: Arm = serde_json::from_str(r#"{"model":"base","effort":"high"}"#).unwrap();
        let mut b = a.clone();
        b.effort = "low".into();
        s.begin(Trial::new(a, b, "second", false, 0), 0);
        assert_eq!(s.trials.len(), 2);
        assert_eq!(s.trials[1].parent, 1);
        for _ in 0..4 {
            s.production(
                &Route {
                    revision: 1,
                    step: 100,
                },
                false,
                0,
            );
        }
        assert!(s.trials.is_empty());
        let states: Vec<_> = s
            .history
            .iter()
            .map(|v| v["state"].as_str().unwrap())
            .collect();
        assert!(states.contains(&"ADOPTED"));
        assert_eq!(&states[states.len() - 2..], ["UNVERIFIED", "ROLLED-BACK"]);
        assert_eq!(s.history[s.history.len() - 2]["reason"], "parent_changed");
        assert_eq!(s.history.last().unwrap()["reason"], "first_four");
    }
    #[test]
    fn late_evidence_and_a_only_cap() {
        let mut s = trial(false);
        wins(&mut s, 2);
        for step in [50, 80] {
            for _ in 0..4 {
                s.production(&Route { revision: 1, step }, true, 0);
            }
        }
        for i in 0..8 {
            s.pair(format!("late{i}"), [WIN[1], WIN[0]], 0);
        }
        assert!(s.trials.is_empty());
        let mut s = trial(false);
        for i in 0..71 {
            s.pair(format!("tie{i}"), [WIN[0]; 2], 0);
        }
        wins(&mut s, 9);
        assert_eq!(s.trials[0].share, 50);
        s.production(&Route::default(), true, 0);
        assert!(s.trials.is_empty());
    }
}
