#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

/// A test reply read back as a stored final answer.
pub(crate) fn said_final(text: &str) -> wefton_contracts::turn_text::FinalAnswer {
    wefton_contracts::turn_text::TurnText::from_stored(text.to_string(), Some(false))
        .final_answer()
        .expect("stored final test reply")
}

pub mod acceptance;
pub mod break_leadwords_bounds;
pub mod dg_locks;
pub mod goeson;
pub mod inv_idempotent_send_random_acceptance;
pub mod opt_o23a_handoff_sources_acceptance;
pub mod p02_task_cancel_hint;
pub mod sr_pm14_acceptance;
pub mod sr_wf_04_acceptance;
pub mod sr_wf_05_acceptance;
pub mod u_c4_messages_a_message_service;
pub mod u_c4_messages_a_msg_send;
pub mod u_c4_messages_a_msg_send_b;
pub mod u_c4_messages_a_msg_send_c;
pub mod u_c4_messages_a_task_lifecycle;
pub mod u_c4_messages_a_task_lifecycle_b;
pub mod u_c4_messages_c_msg_query;
pub mod u_c4_messages_c_msg_query_b;
pub mod u_c4_messages_d_msg_failures;
pub mod u_c5_msg_lock_input_guard;
pub mod u_c_messages_patch_stubs;
pub mod u_join_refusal_next_step;
pub mod u_loopguard_turn;
pub mod u_pm1_blocker;
pub mod u_pm1_partial;
pub mod u_pm1_worker_complete;
pub mod u_role_auto_review;
pub mod u_role_dead_ends;
pub mod u_role_dispatch_apply;
pub mod u_role_dispatch_tasks;
pub mod u_role_similar_orders;
pub mod u_rootstore_send;
pub mod u_task_scope_return;

#[allow(dead_code)]
#[path = "dispatch_support/fixture.rs"]
mod dispatch_harness;
#[path = "common/msg_query_fakes.rs"]
mod msg_query_fakes;
#[allow(dead_code)]
#[path = "../../../testkit/src/slot_fixture.rs"]
mod slot_harness;
#[allow(dead_code)]
#[path = "common/task_lifecycle_fakes.rs"]
mod task_lifecycle_fakes;

fn check_cases<C>(
    cases: &[C],
    name: impl Fn(&C) -> &'static str,
    check: impl Fn(&C) + std::panic::RefUnwindSafe,
) where
    C: std::panic::RefUnwindSafe,
{
    let mut failed = Vec::new();
    for case in cases {
        if std::panic::catch_unwind(|| check(case)).is_err() {
            failed.push(name(case));
        }
    }
    assert!(failed.is_empty(), "failed cases: {}", failed.join(", "));
}
