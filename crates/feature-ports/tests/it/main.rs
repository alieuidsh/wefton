#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

pub mod acceptance;
pub mod acceptance_compose;
pub mod acceptance_compose_forwards;
pub mod acceptance_compose_migration;
pub mod acceptance_compose_reply_settlement;
pub mod acceptance_decimal_ops;
pub mod acceptance_graph_matrix;
pub mod acceptance_service_graph;
pub mod u_c_launch_commit_ports;
pub mod u_c_lifecycle_owner_refs;
pub mod u_c_ports_review_patch_stubs;
pub mod u_c_ports_tokens_slot;
pub mod u_n01_graph_owner;
pub mod u_n01_graph_owner_cleanup;
pub mod u_n01_graph_owner_forwarding;
pub mod u_n01_native_owner_forward;
pub mod u_n01_owner_graph_forward;
pub mod u_n01_routing_snapshot;
pub mod u_ports_run_record;

#[path = "support/admission_token.rs"]
mod admission_token;
pub mod brk_nopin_p1_actor;
#[allow(dead_code)]
#[path = "support/compose_c5.rs"]
mod compose_c5;
pub mod review_invalidations;
