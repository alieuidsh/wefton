use super::runtime::Outcome;
use super::*;

fn skill_hash(p: &Policy) -> Option<String> {
    std::fs::read(p.skill_file.as_ref()?)
        .ok()
        .map(|v| sha256_hex(&v))
}
fn deadline() -> u64 {
    now() + wefton_agents::eval_plan::pair_deadline_minutes() * 60
}

impl Control {
    fn propose(&mut self, cause: &str, save: bool) -> Outcome<Trial> {
        let s = self.state();
        let p = s.policy.clone();
        let a = s.scope.current(&p.baseline);
        let trigger = json!({"cause":cause,"cost_down":save,"baseline":a,"baseline_hash":digest(&a),
            "counts":s.scope.window.classes,"reviews":s.scope.window.n,"passes":s.scope.window.passes,
            "evidence":digest(&s.scope.window.evidence),"catalog":p.catalog.iter().map(|v|(&v.model,&v.efforts,v.tier)).collect::<Vec<_>>()});
        let started = now();
        let judge = p
            .auditor(&[&a.model, &p.researcher])
            .ok_or("not_independent")?
            .model
            .clone();
        let (answer,_)=self.turn(&p.researcher,"",json!({"role":"researcher","trigger":trigger,"request":"Select one engineer configuration. Only model, effort, system, skill and brief are editable. Guidance choices are standard, edges, architecture, examples and concise."}),true,started+1800)?;
        let b: Arm = serde_json::from_value(answer).map_err(|_| "invalid_candidate")?;
        if !p.candidate(&a, &b, save)
            || self.sibling().and_then(|s| s.policy.audit.as_ref()) == Some(&b.model)
        {
            return Err("invalid_candidate");
        }
        let mut trial = Trial::new(a, b, cause, save, started);
        if trial.b.brief {
            trial.skill_hash = Some(skill_hash(&p).ok_or("skill_unavailable")?);
        }
        let packet = json!({"role":"reviewer","proposal":trial.b,"candidate_hash":digest(&trial.b),
            "trigger":trigger,"constraints":"Performance only. Preserve safety, task scope and review criteria."});
        let (answer, _) = self.turn(&judge, "", packet, true, started + 3600)?;
        if answer != json!("PASS") {
            return Err("review_refused");
        }
        Ok(trial)
    }

    fn audit(&mut self, pass: bool, author: &str, evidence: &Value) -> Audit {
        if !pass {
            return Audit::Skipped;
        }
        let judge = self
            .state()
            .policy
            .auditor(&[author])
            .map(|seat| seat.model.clone());
        let ordinal = self.state().scope.monitor.ordinal + 1;
        if !ordinal.is_multiple_of(5) {
            self.edit().scope.monitor.ordinal = ordinal;
            return Audit::Skipped;
        }
        let funded = judge.as_ref().is_some_and(|id| self.funded(id));
        let s = &mut self.edit().scope;
        let old = s.monitor.reduced;
        let selected = s.monitor.select(funded);
        if old != s.monitor.reduced {
            s.note(
                if funded { "AUDIT-20" } else { "AUDIT-5" },
                if funded {
                    "funded"
                } else {
                    "slice_unavailable"
                },
                now(),
            );
        }
        if !selected {
            return Audit::Skipped;
        }
        if let Some(judge) = judge
            && funded
            && let Ok((answer, _)) = self.turn(
                &judge,
                "",
                json!({"role":"reviewer","audit":evidence}),
                true,
                now() + 1800,
            )
        {
            match answer.as_str() {
                Some("PASS") => return Audit::Confirmed,
                Some("FAIL") => return Audit::Disagree,
                _ => {}
            }
        }
        self.edit()
            .scope
            .note("AUDIT-UNAVAILABLE", "pending", now());
        Audit::Pending
    }

    pub(super) fn review(
        &mut self,
        id: &str,
        pass: bool,
        blocking: &[String],
        assignment: &Assignment,
        evidence: &Value,
    ) -> Result<()> {
        let s = self.state();
        if s.stopped || s.scope.seen.contains(id) {
            return Ok(());
        }
        self.verify_rollback()?;
        let s = self.state();
        let (blocked, frozen) = (s.scope.monitor.blocked, s.scope.monitor.frozen);
        let high = if s.spec { 0.90 } else { 0.85 };
        let low = s.policy.target.unwrap_or(if s.spec { 0.70 } else { 0.60 });
        self.edit().review_due = Some(Due {
            id: id.into(),
            pass,
            blocking: blocking.to_vec(),
            route: assignment.route.clone(),
            ordinal: s.scope.monitor.ordinal + u64::from(pass),
        });
        self.edit().pending = Some("audit".into());
        self.save()?;
        let audit = self.audit(pass, &assignment.arm.model, evidence);
        let s = self.edit();
        s.pending = None;
        s.review_due = None;
        let scope = &mut s.scope;
        scope.seen.insert(id.into());
        scope.window.add(id, pass, blocking);
        scope.monitor.record(Review {
            pass,
            blocking: blocking.len(),
            audit,
        });
        if !blocked && scope.monitor.blocked {
            let (lower, _) = wilson(scope.window.n, scope.window.passes);
            scope.history.push(json!({"state":"COST-BLOCKED","at":now(),"reviews":scope.window.n,"passes":scope.window.passes,
                "lower":lower,"threshold":high,"agreement":scope.monitor.agreement(),"bar":0.95}));
        }
        if !frozen && scope.monitor.frozen {
            scope.note("FROZEN", "review_divergence", now());
        }
        let count = scope.history.len();
        scope.production(&assignment.route, pass, now());
        if count != scope.history.len() {
            self.save()?;
            return self.verify_rollback();
        }
        if scope.busy() || scope.monitor.frozen || blocked && !scope.monitor.blocked {
            return self.save();
        }
        let action = scope.window.action(
            low,
            high,
            scope.monitor.confirmed() && !scope.monitor.blocked,
        );
        let (cause, save) = match action {
            Action::Hold => return self.save(),
            Action::Gate | Action::Dispersed => {
                scope.note(
                    if action == Action::Gate {
                        "SUGGEST-GATE"
                    } else {
                        "DISPERSED"
                    },
                    "findings",
                    now(),
                );
                scope.window = Default::default();
                return self.save();
            }
            Action::Quality(class) => (class, false),
            Action::Save => ("cost", true),
        };
        scope
            .history
            .push(json!({"state":"PROPOSED","at":now(),"cause":cause,"window":scope.window}));
        self.edit().pending = Some("proposal".into());
        self.save()?;
        let decision = self.propose(cause, save);
        let s = self.edit();
        s.pending = None;
        match decision {
            Ok(trial) => s.scope.begin(trial, now()),
            Err(reason) => {
                let state = if matches!(
                    reason,
                    "missing_receipt" | "slice_unavailable" | "skill_unavailable"
                ) {
                    "UNVERIFIED"
                } else {
                    "REFUSED"
                };
                s.scope.note(state, reason, now());
                s.scope.window = Default::default();
            }
        }
        self.save()
    }

    fn paired(&mut self, task: &Task, t: &Trial) -> Outcome<[Row; 2]> {
        let end = deadline().min(t.started + 80 * 7200 + 48 * 3600);
        let mut rows = [Row {
            pass: false,
            merged: false,
            tokens: 0,
        }; 2];
        let first = usize::from(bucket("order", &task.id) >= 50);
        for i in [first, 1 - first] {
            let arm = if i == 0 { &t.a } else { &t.b };
            let (text, rewrite) = self.render(task, arm, end)?;
            let assignment = Assignment {
                seal: digest(task),
                text,
                arm: arm.clone(),
                route: Route::default(),
            };
            let (mut row, _) = self.execute(task, &assignment, true, end)?;
            row.tokens += rewrite;
            rows[i] = row;
        }
        Ok(rows)
    }

    fn replay(&mut self, task: &Task) -> Result<()> {
        let s = self.state();
        if s.stopped || s.scope.monitor.frozen || !s.scope.busy() {
            return Ok(());
        }
        let t = s.scope.trials.last().unwrap().clone();
        let seal = digest(task);
        if t.started + 80 * 7200 + 48 * 3600 <= now() {
            self.edit().scope.end("UNVERIFIED", "expired", now());
            return self.save();
        }
        // Entry on the 80th pair gets its production guard event, but
        // another concurrent assignment cannot purchase an 81st replay.
        if t.rows.len() >= 80 || bucket("pair", &task.id) >= 10 || t.seals.contains(&seal) {
            return Ok(());
        }
        self.edit().pending = Some("pair".into());
        self.save()?;
        let outcome = self.paired(task, &t);
        let s = self.edit();
        s.pending = None;
        match outcome {
            Ok(rows) => {
                let sample = s.verification.entry(t.revision).or_default();
                if sample.len() < 5 {
                    sample.push(task.clone());
                }
                s.receipts
                    .push(json!({"seal":seal,"revision":t.revision,"rows":rows}));
                s.scope.pair(seal, rows, now());
            }
            Err(reason) => s.scope.end("UNVERIFIED", reason, now()),
        }
        self.save()?;
        self.verify_rollback()
    }

    fn verify_rollback(&mut self) -> Result<()> {
        let s = self.state();
        if !s
            .scope
            .history
            .last()
            .is_some_and(|v| v["state"] == "ROLLED-BACK")
        {
            return Ok(());
        }
        let revision = s.scope.history.last().unwrap()["trial"]["revision"]
            .as_u64()
            .unwrap_or_default() as usize;
        let tasks = s.verification.get(&revision).cloned().unwrap_or_default();
        let arm = s.scope.current(&s.policy.baseline);
        let end = now() + 1800;
        self.edit().pending = Some("verification".into());
        let success = tasks.len() == 5
            && tasks.iter().all(|task| {
                let Ok((text, _)) = self.render(task, &arm, end) else {
                    return false;
                };
                let assignment = Assignment {
                    seal: digest(task),
                    arm: arm.clone(),
                    route: Route::default(),
                    text,
                };
                self.execute(task, &assignment, true, end)
                    .is_ok_and(|(row, _)| row.pass)
            });
        let s = self.edit();
        s.pending = None;
        s.scope.note(
            "VERIFICATION",
            if success {
                "pass"
            } else {
                "rollback_verification_failed"
            },
            now(),
        );
        self.save()
    }

    fn refresh_skill(&mut self) -> Result<()> {
        let s = self.state();
        if !s.scope.trials.iter().any(|t| t.b.brief) {
            return Ok(());
        }
        let hash = skill_hash(&s.policy);
        let s = self.edit();
        if s.scope
            .trials
            .iter()
            .all(|t| !t.b.brief || t.skill_hash == hash)
        {
            return Ok(());
        }
        // A changed skill invalidates both a rewrite under test and any
        // paired comparison using a rewriting parent as its baseline.
        if s.scope.busy() {
            s.scope.end("UNVERIFIED", "skill_changed", now());
        }
        for t in &mut s.scope.trials {
            if t.b.brief && t.skill_hash != hash {
                t.b.brief = false;
            }
        }
        s.scope.note("SKILL-CHANGED", "brief", now());
        self.save()
    }

    pub(super) fn prepare(&mut self, task: &Task) -> Result<Assignment> {
        if let Some(a) = self.state().assignments.get(&task.id) {
            if a.seal != digest(task) {
                return Err(invalid());
            }
            return Ok(a.clone());
        }
        if !self.state().stopped {
            // A restart can leave a committed rollback awaiting verification.
            self.verify_rollback()?;
            self.refresh_skill()?;
        }
        self.replay(task)?;
        let s = self.edit();
        let route = s.scope.route(&task.id);
        let mut arm = s.policy.baseline.clone();
        if let Some(t) = s
            .scope
            .trials
            .iter_mut()
            .find(|t| t.revision == route.revision)
        {
            arm = t.b.clone();
            if arm.brief && t.share == 100 && !s.stopped {
                t.dispatched += 1;
                if !t.reminded && (t.dispatched >= 50 || now() >= t.adopted + 7 * 86400) {
                    t.reminded = true;
                    s.scope.note("REMINDER", "brief", now());
                }
            }
        }
        let (text, _) = self.render(task, &arm, deadline()).map_err(unavailable)?;
        let a = Assignment {
            seal: digest(task),
            text,
            arm,
            route,
        };
        self.edit().assignments.insert(task.id.clone(), a.clone());
        self.save()?;
        Ok(a)
    }

    pub(super) fn run(&mut self, task: Task) -> Result<()> {
        if self.state().scope.seen.contains(&task.id) {
            if self
                .state()
                .assignments
                .get(&task.id)
                .is_none_or(|a| a.seal != digest(&task))
            {
                return Err(invalid());
            }
            return Ok(());
        }
        let a = self.prepare(&task)?;
        let (row, evidence) = self
            .execute(&task, &a, false, deadline())
            .map_err(unavailable)?;
        let blocking = evidence["verdict"]["blocking"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect::<Vec<_>>();
        self.edit()
            .receipts
            .push(json!({"task":digest(&task),"production":row,"blocking":blocking}));
        if self.state().stopped {
            self.edit().scope.seen.insert(task.id.clone());
        }
        self.review(&task.id, row.pass, &blocking, &a, &evidence)?;
        self.save()
    }
}
