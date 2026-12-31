//! ACCEPTANCE:
#![allow(clippy::redundant_closure)]

#[test]
fn todo_usage_1_a_quota_row_bound() {
    let observed =
        std::panic::catch_unwind(|| wefton_usage::pacing_compose::max_quota_rows_per_evaluation());
    assert_eq!(observed.ok(), Some(1024));
}

#[test]
fn todo_usage_1_a_binding_bound() {
    let observed =
        std::panic::catch_unwind(|| wefton_usage::pacing_compose::max_bindings_per_evaluation());
    assert_eq!(observed.ok(), Some(1024));
}

#[test]
fn todo_usage_1_a_body_byte_bound() {
    let observed = std::panic::catch_unwind(|| wefton_usage::pacing_compose::max_body_bytes());
    assert_eq!(observed.ok(), Some(4096));
}

#[test]
fn todo_usage_1_a_render_bound() {
    let observed =
        std::panic::catch_unwind(|| wefton_usage::pacing_compose::max_rendered_candidates());
    assert_eq!(observed.ok(), Some(64));
}

#[test]
fn todo_usage_1_a_retained_state_bound() {
    let observed = std::panic::catch_unwind(|| wefton_usage::pacing_compose::pacing_state_cap());
    assert_eq!(observed.ok(), Some(4096));
}
