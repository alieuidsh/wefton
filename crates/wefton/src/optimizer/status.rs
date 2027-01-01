use super::*;
pub(super) fn label(state: &str) -> (&'static str, &'static str) {
    match state {
        "SAFETY-TIGHTEN" => ("Reduced spending limits", "已調降支出上限"),
        "CONFIGURED" => ("Configured", "已設定"),
        "PROPOSED" => ("Proposal requested", "已要求提案"),
        "EVALUATING" => ("Testing both settings", "正在測試兩種設定"),
        "ROLLOUT-50" => ("Candidate at 50%", "候選設定使用率 50%"),
        "ROLLOUT-80" => ("Candidate at 80%", "候選設定使用率 80%"),
        "ADOPTED" => ("Adopted", "已採用"),
        "ROLLED-BACK" => ("Rolled back", "已還原"),
        "VERIFICATION" => ("Rollback check", "還原檢查"),
        "INCONCLUSIVE" => ("Inconclusive", "證據不足"),
        "UNVERIFIED" => ("Unverified", "未驗證"),
        "REFUSED" => ("Proposal refused", "提案遭拒"),
        "DISPERSED" => ("No common cause", "無共同原因"),
        "SUGGEST-GATE" => (
            "Add an automated check before review",
            "建議在審查前加入自動檢查",
        ),
        "COST-BLOCKED" => (
            "Audit disagreement paused cost reduction",
            "稽核結果不一致，暫停降低成本",
        ),
        "FROZEN" => (
            "Conflicting quality signals paused optimization",
            "品質指標不一致，已暫停最佳化",
        ),
        "SKILL-CHANGED" => (
            "Brief skill changed. Rewriting stopped",
            "任務說明技能已變更，停止改寫",
        ),
        "UPDATE-SKILL" | "REMINDER" => (
            "Update your brief skill with the tested wording",
            "請將測試過的措辭加入任務說明技能",
        ),
        "AUDIT-5" => (
            "Limited capacity. Audit 5% of passes",
            "可用額度不足，稽核 5% 通過項目",
        ),
        "AUDIT-20" => ("Audit 20% of passes", "稽核 20% 通過項目"),
        "AUDIT-UNAVAILABLE" => ("Audit unavailable", "無法稽核"),
        "STOP" => ("Stopped", "已停止"),
        "RESUME" => ("Resumed", "已繼續"),
        "RELEASE" => ("Hold released", "已解除暫停"),
        _ => ("Interrupted", "已中斷"),
    }
}
impl Control {
    pub(super) fn display(
        &self,
        mode: super::idle::Mode,
        machine: bool,
        out: &mut dyn Write,
    ) -> Result<()> {
        let s = self.state();
        let scope = &s.scope;
        let active = scope.trials.last().map(Trial::snapshot);
        let w = &scope.window;
        if machine {
            let value = json!({"configured":true,"mode":mode.name(),"mode_notice":super::MODE_NOTICE,"paired_tests_active":super::runtime::available(),"stopped":s.stopped,"unit":if s.spec{"spec"}else{"code"},
                "frozen":scope.monitor.frozen,"cost_blocked":scope.monitor.blocked,"agreement":scope.monitor.agreement(),
                "audit_rate":if scope.monitor.reduced{5}else{20},"reviews":w.n,"passes":w.passes,
                "bounds":wilson(w.n,w.passes),"active":active,"history":scope.history,"pools":self.db.pools,
                "experiment_tokens":s.receipts.iter().filter(|r| r["experiment"] == true).filter_map(|r| r["tokens"].as_u64()).sum::<u64>()});
            return writeln!(out, "{value}").map_err(unavailable);
        }
        if !super::runtime::available() {
            writeln!(
                out,
                "Paired tests are not active yet. / 成對測試尚未啟用。 {}",
                super::MODE_NOTICE
            )
            .map_err(unavailable)?;
        }
        let (en, zh) = if mode == super::idle::Mode::Off {
            ("Off", "已關閉")
        } else if s.stopped {
            ("Stopped", "已停止")
        } else if scope.monitor.frozen {
            ("Paused", "已暫停")
        } else {
            ("Running", "執行中")
        };
        writeln!(
            out,
            "{en}. {} of {} passed first review. / {zh}。初審通過 {} 件，共 {} 件。",
            w.passes, w.n, w.passes, w.n
        )
        .map_err(unavailable)?;
        if mode == super::idle::Mode::Off {
            let switch =
                super::idle::switch_on(self.path.parent().ok_or_else(invalid)?, &self.project);
            writeln!(
                out,
                "Switch it on with `{switch}`. / 開啟方式：`{switch}`。"
            )
            .map_err(unavailable)?;
        }
        for row in &scope.history {
            let (en, zh) = label(row["state"].as_str().unwrap_or_default());
            let detail = match row["reason"].as_str() {
                Some("slice_unavailable") => {
                    ("Experiment allowance unavailable.", "實驗額度不足。")
                }
                Some("rollback_verification_failed") => ("Verification failed.", "驗證失敗。"),
                Some("first_four") => ("First four reviews failed.", "前四次審查皆未通過。"),
                Some("pass") => ("Passed.", "通過。"),
                _ => ("", ""),
            };
            let (why, reason) = detail;
            if why.is_empty() {
                writeln!(out, "{en}. / {zh}。").map_err(unavailable)?;
            } else {
                writeln!(out, "{en}. {why} / {zh}。{reason}").map_err(unavailable)?;
            }
            if matches!(
                row["state"].as_str(),
                Some("ADOPTED" | "ROLLED-BACK" | "INCONCLUSIVE")
            ) {
                show_scores(&row["trial"], out)?;
            }
            if row["state"] == "COST-BLOCKED" {
                let (k, n) = (&row["agreement"][0], &row["agreement"][1]);
                let (passes, total) = (&row["passes"], &row["reviews"]);
                let lower = row["lower"].as_f64().unwrap_or_default() * 100.;
                let threshold = row["threshold"].as_f64().unwrap_or_default() * 100.;
                writeln!(out,"First reviews {passes}/{total}, lower bound {lower:.1}%, target {threshold:.0}%. Audits {k}/{n}, required 95%. / 初審 {passes}/{total}，下限 {lower:.1}%，目標 {threshold:.0}%。稽核 {k}/{n}，須達 95%。").map_err(unavailable)?;
            }
        }
        if let Some(a) = active {
            let share = &a["share"];
            let forward = a["production_probability"].as_f64().unwrap_or_default() * 100.;
            let worse = a["production_rollback"].as_f64().unwrap_or_default() * 100.;
            if a["cost_down"] == true {
                writeln!(out,"B receives {share}%. Probability of staying within 5 points or better {forward:.1}%, risk of losing over 10 points {worse:.1}%. / B 使用率 {share}%。落後不超過 5 個百分點或更佳的機率 {forward:.1}%，下降超過 10 個百分點的風險 {worse:.1}%。").map_err(unavailable)?;
            } else {
                writeln!(out,"B receives {share}%. Live probability of improvement {forward:.1}%, risk of losing over 10 points {worse:.1}%. / B 使用率 {share}%。實際改善機率 {forward:.1}%，下降超過 10 個百分點的風險 {worse:.1}%。").map_err(unavailable)?;
            }
            show_scores(&a, out)?;
        }
        Ok(())
    }
}

fn show_scores(a: &Value, out: &mut dyn Write) -> Result<()> {
    let scores = &a["scores"];
    let n = scores["pairs"].as_u64().unwrap_or_default();
    let (mut changes, mut zh) = (vec![], vec![]);
    for (field, en, name) in [
        ("model", "model", "模型"),
        ("effort", "effort", "推理強度"),
        ("system", "instructions", "系統指示"),
        ("skill", "skill description", "技能說明"),
        ("brief", "brief wording", "任務措辭"),
    ] {
        if a["a"][field] != a["b"][field] {
            changes.push(en);
            zh.push(name);
        }
    }
    writeln!(
        out,
        "A is the baseline. B changes {}. / A 為原設定。B 調整{}。",
        changes.join(", "),
        zh.join("、")
    )
    .map_err(unavailable)?;
    if n == 0 {
        return Ok(());
    }
    let (x, y) = (&scores["a_pass"], &scores["b_pass"]);
    let cost = &scores["tokens"];
    let p = scores["better"].as_f64().unwrap_or_default() * 100.;
    let ni = scores["noninferior"].as_f64().unwrap_or_default() * 100.;
    let risk = scores["worse"].as_f64().unwrap_or_default() * 100.;
    writeln!(out,"{n} pairs. A passed {x}, B passed {y}. Total tokens {cost}. / {n} 組配對。A 通過 {x} 件，B 通過 {y} 件。總詞元數 {cost}。").map_err(unavailable)?;
    writeln!(out,"B better {p:.2}%, within 5 points or better {ni:.2}%, over 10 points worse {risk:.2}%. / B 較佳 {p:.2}%，落後不超過 5 個百分點或更佳 {ni:.2}%，落後超過 10 個百分點 {risk:.2}%。").map_err(unavailable)
}
