#![allow(missing_docs)]

pub mod acp_g01_manifest_acceptance;
pub mod acp_g02_driver_acceptance;
pub mod acp_g04_iso_rules_acceptance;
pub mod acp_g05_iso_launch_acceptance;
pub mod acp_g07_errors_acceptance;
pub mod acp_g08_permission_acceptance;
pub mod acp_g09_community_add_acceptance;
pub mod acp_g11_tier_labels_acceptance;
pub mod acp_g13_instr_login_acceptance;
pub mod acp_g14_usage_models_acceptance;
pub mod acp_verified_launch_acceptance;
pub mod f_f_transports_26_refusals;
pub mod rootfail_base_red;
pub mod rootfail_failure_table;
pub mod rt1_runtime_identity;
pub mod rt20_pi;
pub mod rt22_grok;
pub mod rt24_muse;
pub mod rt5_oneshot;
pub mod rt6a_oneshot_mapper;
pub mod u_c5_nat_config;
pub mod u_c5_transports_a_event_queue;
pub mod u_c5_transports_b_framing;
pub mod u_c5_transports_b_rpc_client;
pub mod u_c5_transports_d_captured_child;
pub mod u_c5_transports_d_pty_parse;
pub mod u_c5_transports_g_structured_cli;
pub mod u_c5_transports_g_structured_cli_edges;
pub mod u_c5_transports_h_xport_a2a;
pub mod u_c5_transports_h_xport_a2a_edge;
pub mod u_n01_codex_wire;
pub mod u_n01_native_open;
pub mod u_n01_uncertain_spawn_rpc;
pub mod u_windows_login;

#[allow(dead_code, unused_imports)]
#[path = "u_c5_transports_g_structured_cli_common/mod.rs"]
pub mod u_c5_transports_g_structured_cli_common;
#[path = "u_c5_transports_h_xport_a2a_common/mod.rs"]
mod u_c5_transports_h_xport_a2a_common;
