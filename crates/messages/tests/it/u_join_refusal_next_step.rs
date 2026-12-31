//! A refused join merge carries the redo command everywhere it is shown:
//! the shared next-step text (used by `wait`, `runner status` and the
//! worker notice) must name the merge redo for join refusals, or resending
//! the same bad merge refuses again.

use wefton_messages::wait_events::{refused_report_text, report_refused_next_step};

#[test]
fn join_refusals_carry_the_redo() {
    for reason in ["join_foreign_merge", "join_wrong_parent", "join_octopus"] {
        let (en, _) = report_refused_next_step("t1", reason);
        assert!(
            en.contains("merge"),
            "{reason} must name the merge redo, got: {en}"
        );
        let line = refused_report_text("t1", reason);
        assert!(
            line.contains("merge"),
            "{reason} status line must name the merge redo, got: {line}"
        );
    }
}
