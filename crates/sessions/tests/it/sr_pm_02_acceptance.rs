//! ACCEPTANCE:

use crate::r8_run_host::{rig_for_runtime, step_request};

fn check_unsupported_signal(runtime_id: &'static str) {
    let rig = rig_for_runtime(runtime_id);
    let request = step_request("human:test");
    let outcome = rig.session.run_host(&request).unwrap();
    let signal = outcome
        .l1_instruction_file_signal
        .expect("run_host must report the instruction file fallback");
    assert_eq!(signal.reason, "l1_instruction_file_unsupported");
    assert_eq!(signal.runtime_id, runtime_id);
    assert_eq!(
        signal.message_en,
        "This runtime received role instructions in the turn because it has no verified per-space instruction file."
    );
    assert_eq!(
        signal.message_zh_tw,
        "此執行環境尚無經驗證的工作區專用指示檔，角色指示已透過本輪訊息傳送。"
    );
    assert!(
        signal.message_zh_tw.chars().all(|c| !c.is_ascii()),
        "the translation must not interpolate the runtime name"
    );
    let prefix = format!(
        "Role profile: worker\n\n{}\n\n---\n\n",
        wefton_session_rules::role_prompts::prompt("worker").unwrap()
    );
    assert!(rig.sent_text(0).starts_with(&prefix));
}

#[test]
fn sr_pm_02_pi_reports_unsupported_instruction_file() {
    check_unsupported_signal("pi.pi");
}

#[test]
fn sr_pm_02_muse_reports_unsupported_instruction_file() {
    check_unsupported_signal("meta.muse");
}

#[test]
fn sr_pm_02_grok_reports_unsupported_instruction_file() {
    check_unsupported_signal("xai.grok");
}
