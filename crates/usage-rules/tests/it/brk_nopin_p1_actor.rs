//! The leader that holds
//! the project's live lease may run `agent resume`
//! (`wefton_agents::agent_lifecycle::resume_agent` judges with
//! `may_lead`), so the quota-hold "to retry now" line must name the
//! leader too — like the set-model/maintenance repairs this change
//! already fixed.

#[test]
fn brk_quota_resume_hint_names_the_leader_too() {
    use wefton_contracts::usage_check_records::Language;
    use wefton_usage_rules::present::quota_hold_text;
    let text = quota_hold_text("runtime.r", "subscription", None, "a1", Language::En);
    assert!(
        text.contains("agent:<leader>"),
        "leader may resume, so the hint names both actors: {text}"
    );
}
