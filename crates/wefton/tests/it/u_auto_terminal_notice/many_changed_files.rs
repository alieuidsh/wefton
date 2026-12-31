//! A failed turn over a very dirty worktree still records its reply.

use super::*;

#[test]
fn failed_turn_with_a_thousand_changed_files_still_settles() {
    let rig = build_rig("many-files", FailMode::Auth);
    for index in 0..1000 {
        let name = format!("generated_output_with_a_rather_long_file_name_{index:04}.txt");
        std::fs::write(rig.work.join(name), "x").unwrap();
    }
    let error = rig
        .session
        .run_host(&step_request(&rig, None))
        .expect_err("terminal failure must not complete");
    assert_eq!(terminal_reason(&error), "turn_not_completed");
    let reply = settled_text(&rig, "m1");
    assert!(
        reply.len() <= wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES,
        "{}",
        reply.len()
    );
    assert!(reply.contains("\"omitted\":true"), "{reply}");
}
