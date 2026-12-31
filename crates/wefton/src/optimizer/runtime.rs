//! Each turn is a fresh invocation with just the selected packet. This
//! version has no runner that can make one: no program named by the
//! environment or a file may stand in for it. Tests script the answers.
use super::*;

pub(super) type Outcome<T> = std::result::Result<T, &'static str>;
const SLICE: &str = "slice_unavailable";
const MISSING: &str = "missing_receipt";

#[cfg(test)]
fn invoke(packet: Value, _deadline: u64) -> Option<Value> {
    super::tests::scripted(&packet).flatten()
}
#[cfg(not(test))]
fn invoke(_packet: Value, _deadline: u64) -> Option<Value> {
    None
}

/// Whether this program can make an experiment turn.
pub(super) fn available() -> bool {
    cfg!(test)
}

impl Control {
    fn reservation(&self, model: &str) -> Option<(String, Pool)> {
        let p = &self.state().policy;
        let seat = p.seat(model)?;
        let result = invoke(
            json!({"operation":"usage","project":self.project,"pool":seat.pool}),
            now() + 30,
        )?;
        let limit = result["limit"].as_u64()?.min(*p.limits.get(&seat.pool)?);
        let used = result["used"].as_u64()?;
        let epoch = result["window"].as_str()?;
        if epoch.is_empty() || result["available"] != true {
            return None;
        }
        let key = digest(&(&seat.pool, epoch));
        let mut pool = self.db.pools.get(&key).cloned().unwrap_or_default();
        pool.reserve(limit, used, p.max_tokens)
            .then_some((key, pool))
    }
    pub(super) fn funded(&self, model: &str) -> bool {
        self.reservation(model).is_some()
    }
    pub(super) fn turn(
        &mut self,
        model: &str,
        effort: &str,
        packet: Value,
        experiment: bool,
        deadline: u64,
    ) -> Outcome<(Value, u64)> {
        let p = &self.state().policy;
        let seat = p.seat(model).ok_or("unknown_model")?;
        let reserved = p.max_tokens;
        let payload = json!({"operation":"dispatch","project":self.project,"runtime":seat.runtime,
            "model":seat.model,"effort":if effort.is_empty(){seat.highest()}else{effort},
            "max_tokens":reserved,"deadline":deadline,"fresh":true,
            "pool":seat.pool,"isolated":experiment,"packet":packet});
        let key = if experiment {
            let (key, pool) = self.reservation(model).ok_or(SLICE)?;
            self.db.pools.insert(key.clone(), pool);
            Some(key)
        } else {
            None
        };
        // Serial execution has at most one outstanding reservation. The
        // next checkpoint either includes the receipt or retains the hold.
        self.save().map_err(|_| MISSING)?;
        let reply = invoke(payload, deadline).ok_or(MISSING)?;
        let tokens = reply["tokens"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= reserved)
            .ok_or(MISSING)?;
        if let Some(key) = key
            && !self
                .db
                .pools
                .get_mut(&key)
                .unwrap()
                .settle(reserved, tokens)
        {
            return Err(MISSING);
        }
        self.edit().receipts.push(json!({"at":now(),"model":model,"tokens":tokens,"experiment":experiment,"packet":digest(&packet),"reply":digest(&reply)}));
        self.save().map_err(|_| MISSING)?;
        if reply["signer"] != model || reply["body"].is_null() || now() > deadline {
            return Err(MISSING);
        }
        Ok((reply["body"].clone(), tokens))
    }
    pub(super) fn render(
        &mut self,
        task: &Task,
        arm: &Arm,
        deadline: u64,
    ) -> Outcome<(String, u64)> {
        if !arm.brief {
            return Ok((task.text.clone(), 0));
        }
        let model = self.state().policy.stronger.clone();
        let (v,cost)=self.turn(&model,"",json!({"role":"dispatcher","task":task,"allowed":["wording","order","example","clarify"]}),true,deadline)?;
        let edit: Presentation = serde_json::from_value(v).map_err(|_| "scope_changed")?;
        let text = edit.render(&task.text);
        self.edit()
            .receipts
            .push(json!({"original":digest(task),"rendered":digest(&text),"edit":edit}));
        Ok((text, cost))
    }
    pub(super) fn execute(
        &mut self,
        task: &Task,
        assignment: &Assignment,
        experiment: bool,
        deadline: u64,
    ) -> Outcome<(Row, Value)> {
        let arm = &assignment.arm;
        let selected = Task {
            text: assignment.text.clone(),
            ..task.clone()
        };
        let (work, author) = self.turn(
            &arm.model,
            &arm.effort,
            json!({"role":"engineer","task":selected,
            "system":arm.system.text(),"skill":arm.skill.text()}),
            experiment,
            deadline,
        )?;
        let p = self.state().policy.clone();
        let artifact = work
            .get("artifact")
            .filter(|v| !v.is_null())
            .ok_or(MISSING)?;
        let (verdict, review) = self.turn(
            &p.reviewer,
            "",
            json!({"role":"reviewer","task":selected,"artifact":artifact,"rubric":p.rubric}),
            experiment,
            deadline,
        )?;
        let pass = verdict["pass"].as_bool().ok_or(MISSING)?;
        // A first verdict is never inferred from a merge. Only a terminal
        // receipt from the adapter closes the row, including failed rows.
        let merged = verdict["merged"].as_bool().ok_or(MISSING)?;
        Ok((
            Row {
                pass,
                merged,
                tokens: author + review,
            },
            json!({"verdict":verdict,"task":selected,"artifact":artifact}),
        ))
    }
}
