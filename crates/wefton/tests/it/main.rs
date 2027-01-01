#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

// No test sees the home of the account that runs it.
wefton_testkit::made_up_home!();

/// A test reply read back as a stored final answer.
pub(crate) fn said_final(text: &str) -> wefton_contracts::turn_text::FinalAnswer {
    wefton_contracts::turn_text::TurnText::from_stored(text.to_string(), Some(false))
        .final_answer()
        .expect("stored final test reply")
}

#[cfg(target_os = "linux")]
#[test]
fn a_test_program_leaves_nothing_in_the_home_it_started_with() {
    let home = tempfile::tempdir().expect("a home for the program");
    let out = wefton_testkit::command_from(std::env::current_exe().expect("this program"))
        .arg("--list")
        .env_remove(wefton_testkit::made_up_home::ACCOUNT_HOME_VAR)
        .env("HOME", home.path())
        .output()
        .expect("run this program");
    assert!(out.status.success(), "{out:?}");
    let left: Vec<_> = std::fs::read_dir(home.path())
        .expect("list the home")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    assert!(left.is_empty(), "left in the home: {left:?}");
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[path = "support/lock_clock.rs"]
mod lock_clock;

pub mod a1_agy_signable_acceptance;
pub mod abreport;
pub mod acc_cli;
pub mod acc_event_cursor;
pub mod acc_gateway_host;
pub mod acc_gateway_residue;
pub mod acc_gw_translate_failover;
pub mod acc_maintenance;
pub mod acc_messages;
#[cfg(target_os = "linux")]
pub mod acc_no_sandbox_compose;
pub mod acc_p33_taskrules;
pub mod acc_plugins;
pub mod acc_port_qrl;
pub mod acc_port_settle;
pub mod acc_review;
pub mod acc_sessions;
pub mod acc_usage;
pub mod acp_g03_fake_cli_acceptance;
pub mod acp_g09_probe_acceptance;
pub mod acp_g14_usage_models_acceptance;
pub mod acp_g15_e2e_fake_acceptance;
pub mod acp_grok_copilot_acceptance;
pub mod agent_lock_real;
pub mod agent_set_model_effort_notice;
pub mod agent_spawn_sender;
pub mod agy_linux_runtime_01_acceptance;
pub mod api_route_acceptance;
pub mod ask_transfer;
pub mod asksteals;
pub mod assignee_writers;
pub mod auddata_cures;
pub mod auto_review_turn_end;
pub mod auto_testrt_acceptance;
pub mod auto_testrt_default;
pub mod auto_testrt_stub;
pub mod auto_testrt_transport_acceptance;
pub mod auto_timers_acceptance;
pub mod auto_timers_real;
pub mod b2d_wake_policy_acc;
pub mod b461_rework_notice_acceptance;
pub mod backup_restore;
pub mod backup_restore_upgrade;
#[cfg(target_os = "linux")]
pub mod border_acceptance;
pub mod break_obscura_p1;
pub mod break_obscura_p2;
pub mod break_obscura_p3;
pub mod browser_engine_real;
pub mod browser_sandbox_isolation;
pub mod browser_turn_real;
pub mod build_cache_limits;
pub mod bwrap_helper_protocol;
#[cfg(target_os = "linux")]
#[path = "../../../code-index/tests/it/bwrap_probe.rs"]
mod bwrap_probe;
#[cfg(windows)]
#[path = "../../../code-index/tests/it/bwrap_skip.rs"]
mod bwrap_skip;
pub mod catseed_handler_spawn;
pub mod catseed_policy;
pub mod channel_table_acceptance;
pub mod channel_write_acceptance;
pub mod check_todo_acceptance;
pub mod checkfit_limits;
pub mod checkfit_tools;
pub mod checkfit_trial;
#[cfg(target_os = "linux")]
mod cloned_repository_settings;
mod gittrust_one_function;
pub mod mcp_server_command;
pub mod mcp_stdin;
pub mod model_claim_refused;
pub mod model_turn_gate;
mod multi_provider_acceptance;
mod option_readers;
pub mod pi_real_turn;
pub mod pi_setup_fetch_acceptance;
#[cfg(target_os = "linux")]
mod setup_fetch_flag_value;
pub mod setup_two_runtimes_acceptance;
#[cfg(target_os = "linux")]
mod silentok;
mod turn_relay_acceptance;
pub mod turn_supervisor_parity;
// The installed find and index handlers are registered only on Linux.
#[cfg(target_os = "linux")]
pub mod ci_code_index_acceptance;
#[cfg(target_os = "linux")]
pub mod ci_code_index_complete;
#[cfg(windows)]
pub mod ci_code_index_complete {
    crate::bwrap_skip::skip!(real_iso_branch_queries_see_calls_between_changed_and_unchanged_files);
    crate::bwrap_skip::skip!(real_iso_cut_and_unchecked_answers_say_so);
    crate::bwrap_skip::skip!(real_iso_changed_worktree_files_answer_from_the_graph_of_the_tree);
    crate::bwrap_skip::skip!(library_search_says_what_it_left_out);
}
pub mod cmd_parity_acceptance;
#[cfg(windows)]
pub mod ci_code_index_acceptance {
    crate::bwrap_skip::skip!(real_iso_wefton_binary_index_find_mcp_end_to_end);
    crate::bwrap_skip::skip!(
        real_iso_cli_flag_validation_equals_syntax_red_list_live_scan_and_non_repo_cwd
    );
}
#[cfg(target_os = "linux")]
pub mod ci_code_index_containment;
#[cfg(windows)]
pub mod ci_code_index_containment {
    crate::bwrap_skip::skip!(
        real_iso_renamed_binary_and_live_find_require_isolated_parser_containment
    );
    crate::bwrap_skip::skip!(real_iso_parser_launcher_exits_before_startup);
}
pub mod ci_code_index_parser;
#[cfg(target_os = "linux")]
#[path = "../../../code-index/tests/it/scratch.rs"]
mod ci_code_index_scratch;
#[cfg(target_os = "linux")]
pub mod ci_code_index_space_acceptance;
#[cfg(windows)]
pub mod ci_code_index_space_acceptance {
    crate::bwrap_skip::skip!(real_iso_bubblewrap_space_runs_wefton_search_and_mcp_enforces_scope_and_triggers_zero_resident);
}
#[cfg(target_os = "linux")]
#[allow(
    unsafe_code,
    reason = "tests pin the facade worktree/profile env under a lock"
)]
pub mod agent_interface_acceptance;
pub mod brk_nopin_p1;
pub mod client_notice_daemon;
pub mod clock_step_daemon;
mod command_answers_acceptance;
pub mod command_catalog;
pub mod commands_table_acceptance;
#[cfg(target_os = "linux")]
mod community_first_run_acceptance;
pub mod community_readiness;
pub mod cov_review_rec;
pub mod ctx_defaults_cli;
#[cfg(target_os = "linux")]
pub mod d42_setup_selected_steps;
mod data_layout_acceptance;
pub mod data_layout_walk;
#[cfg(target_os = "linux")]
pub mod dependson_flow;
mod desktop_env_acceptance;
pub mod desktop_space_retire_acceptance;
mod desktop_switch_acceptance;
pub mod dg_msglog_cli;
pub mod dg_msglog_step;
pub mod dg_packets_v2;
pub mod dg_rvro_cli;
mod disk_acceptance;
#[cfg(target_os = "linux")]
mod disk_scratch;
#[cfg(target_os = "linux")]
pub mod diskfull_cures;
pub mod dispatcher_resources_real;
mod docs_cmd_truth;
mod docs_common;
mod docs_ref_truth;
#[cfg(target_os = "linux")]
mod docs_walk;
pub mod doctor_01_acceptance;
pub mod dry_run_contract;
pub mod ea_effect_authorization_real;
pub mod ea_sandbox_init_activation;
pub mod env_switch_tripwire;
#[cfg(target_os = "linux")]
pub mod etxtbsy_stress;
pub mod evcur_wait;
pub mod f_f_agents_43_refusal;
pub mod f_f_cli_41_batch;
pub mod f_f_cli_41_context;
pub mod f_f_maintenance_30_refusals;
pub mod f_f_messages_31_refusals;
pub mod f_f_review_36_refusals;
pub mod f_f_usage_27_acceptance;
pub mod f_projects_45_acceptance;
pub mod f_skill_rules_142_o2_acceptance;
mod first_run_next_step;
#[cfg(target_os = "linux")]
pub mod first_use_trial;
pub mod firstday_task_states;
pub mod fix_auto_loop_ab09_acceptance;
#[cfg(target_os = "linux")]
mod flag_refusals;
pub mod foursmall_index;
pub mod gag_task_close_cli;
#[cfg(target_os = "linux")]
pub mod golden;
pub mod gops_maintenance_gates;
pub mod growth_r1;
pub mod handwork;
mod harness;
pub mod harness_selftest;
#[cfg(target_os = "linux")]
mod host_file_truth_docs;
pub mod host_svc_01_wiring;
pub mod host_svc_03_ipc;
pub mod host_svc_03_r3_ipc;
pub mod identity_acceptance;
pub mod inbox_cli;
pub mod ins_login_01_acceptance;
pub mod ins_models_01_acceptance;
pub mod ins_settings_01_acceptance;
pub mod int_f_usage_27_acceptance;
pub mod int_f_usage_rules_35_acceptance;
pub mod int_f_usage_rules_35_rs_acceptance;
pub mod int_rt_transport_grok_acceptance;
#[cfg(target_os = "linux")]
pub mod int_rt_transport_grok_lifecycle;
pub mod int_rt_transport_grok_smoke;
pub mod int_rt_transport_grok_support;
pub mod int_rt_transport_pi;
pub mod lateword_e2e;
pub mod leadwords_e2e;
pub mod leaselife_lease;
pub mod lifecycle_clock_bridge;
pub mod linux_prod_path;
pub mod livefind3_drop_stops_turn;
pub mod livefind3_status_present;
pub mod livefinde;
pub mod lnx_d03_setup_first_project_acceptance;
pub mod lnx_d06_seccomp_cgroup_acceptance;
pub mod lnx_d07_runtime_symlink_reason_acceptance;
pub mod lnx_d08_runtime_not_offered_acceptance;
pub mod lnx_d12_help_flags_acceptance;
pub mod lnx_d13_install_docs;
pub mod lnx_d13_install_docs_acceptance;
pub mod lnx_d14_keyring_acceptance;
pub mod lnx_d15_data_perms_acceptance;
pub mod lnx_d20_setup_runtime_answer_acceptance;
pub mod lnx_d24_unknown_cmd_help_acceptance;
pub mod lnx_d26_maint_ok;
pub mod lnx_d29_model_label_space;
pub mod lnx_d30_stale_budget_attempt_acceptance;
pub mod lnx_d41_runner_failure_hint;
pub mod lnx_d43_partial_notify_leader_record_acceptance;
pub mod lnx_d44_b1_update_check_acceptance;
pub mod lnx_d44_fetch_cleanup_err_acceptance;
pub mod lnx_d44_setup_fetch_a_acceptance;
#[cfg(target_os = "linux")]
pub mod lnx_d44_setup_fetch_b_acceptance;
#[cfg(target_os = "linux")]
pub mod lnx_d47_muse_installed_setup;
pub mod lnx_d47_muse_linux_admission_a_acceptance;
pub mod lnx_d51_worker_channel_by_exe;
pub mod lnx_d52_report_guard_private_copy_acceptance;
pub mod lnx_d53_report_refused_notice_acceptance;
pub mod lnx_d54_session_stop_cli;
pub mod lnx_d56_settled_at_acceptance;
pub mod lnx_d57_cargo_target_acceptance;
pub mod lnx_rr4_d60_review_run_bind_acceptance;
pub mod loadrobust_core;
#[cfg(target_os = "linux")]
mod login_hints;
#[cfg(target_os = "linux")]
mod login_status;
pub mod mainref_acceptance;
pub mod mainref_one_function;
pub mod maintenance_runtime_list;
pub mod mcp_stdio_roundtrip;
pub mod mcphook_01_session_entry_acceptance;
#[cfg(target_os = "linux")]
mod message_send;
#[cfg(target_os = "linux")]
mod message_send_turn;
pub mod mod_acceptance;
#[cfg(target_os = "linux")]
mod model_sync_repair;
pub mod msgscope_real;
pub mod n01_agent_ask_cli;
pub mod n01_agent_lead_cli;
pub mod n01_backup_create;
pub mod n01_backup_win_key_files;
pub mod n01_bilingual_text;
pub mod n01_probe_persistence;
pub mod n01_project_limits_cli;
pub mod n01_project_open_cli;
pub mod n01_report_checks;
pub mod n01_review_cli;
pub mod n01_review_loop_fix;
pub mod n01_review_loop_recovery;
pub mod n01_review_loop_sync;
pub mod n01_runtime_ready;
pub mod n01_scope2_agents_scope;
pub mod n01_storefix_review_real_store;
pub mod n01_wire_routes;
pub mod n03_retention_claim_acceptance;
pub mod n09_usage_bind_acceptance;
pub mod n31_schema_real;
#[cfg(target_os = "linux")]
mod newcomer_terminal;
pub mod nohuman_lead_gates;
pub mod nopin2_followups;
pub mod nopin_r2_purpose;
pub mod nopin_unpinned_choice_acceptance;
pub mod o01_setup_canary;
pub mod o02_launch_conditions_cli;
pub mod onevendor2_r2_leader_seat;
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub mod onevendor2_r2_real_iso;
pub mod opt_m15;
pub mod opt_m7m14;
pub mod opt_o06_leader_inbox_acceptance;
pub mod opt_o08_review_instruction_files_acceptance;
pub mod opt_o09a_mcp_tool_descriptions_acceptance;
pub mod optimizer_history;
pub mod p01_golden_k2b_acceptance;
#[cfg(target_os = "linux")]
pub mod p01_golden_k2e_acceptance;
pub mod p04_testmerge;
pub mod p074_sshcwd_acceptance;
pub mod p110_failrec;
pub mod p11_artverify_acceptance;
pub mod p13_reviewoid_acceptance;
pub mod p34_agentlife_pf_acceptance;
pub mod p36_reviewrest_l1_c1_acceptance;
pub mod p398_stallspin_acceptance;
pub mod packet_store_names;
pub mod personask_r3;
pub mod personask_r4;
pub mod pilot_p05_blocked_attention;
pub mod pm04_brief_cap_acceptance;
pub mod pm12_acceptance;
pub mod policy_limits_locale;
pub mod printed_commands;
#[cfg(target_os = "linux")]
mod promises;
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
mod provider_live_trial;
pub mod qrl_s1_runtime_holds;
pub mod r5_begin_ask_real;
pub mod r6_join_acceptance;
#[cfg(all(target_os = "linux", feature = "test-runtime", debug_assertions))]
pub mod real_iso_grokreal_turn;
pub mod real_iso_leadflow_chain;
pub mod real_iso_leadflow_next_audience;
pub mod real_iso_leadflow_retired;
pub mod real_iso_leadflow_scope_return;
#[cfg(all(target_os = "linux", feature = "test-runtime", debug_assertions))]
pub mod real_iso_loginrenew_turns;
#[cfg(target_os = "linux")]
pub mod real_iso_ownjoin_home;
#[cfg(target_os = "linux")]
pub mod real_iso_ownlogin;
pub mod real_iso_redteam;
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub mod real_iso_rootpack;
#[path = "runtime_list_ship_01_acceptance.rs"]
pub mod real_iso_runtime_list_ship_01_acceptance;
pub mod real_iso_seatshown;
pub mod real_iso_stayup;
pub mod realacp_r9_live_effort;
pub mod realacp_script_repros;
pub mod rec03_concurrent;
pub mod rec03_evidence;
pub mod rel_02_security_doc;
pub mod rel_03_changelog;
pub mod rel_03_changelog_acceptance;
pub mod rel_readme_o2_k_acceptance;
pub mod retention_real_fs;
pub mod retire_agent_real;
pub mod reverify_at_delete;
pub mod rf_r03_quota_group_hold_acceptance;
#[cfg(target_os = "linux")]
pub mod role_boundary_acceptance;
pub mod role_workflow_e2e_dispatch;
pub mod role_workflow_e2e_review;
pub mod roles_doc_sync;
pub mod roletext_consistency;
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub mod rootfail_review_timer_sweep;
pub mod routed_help_acceptance;
pub mod rt07_linuxlogin_acceptance;
pub mod rt12a_usagejson_o5_acceptance;
pub mod rt12a_usagejson_o7_acceptance;
pub mod rt13_loginhealth_acceptance;
pub mod rt13_loginhealth_o2_acceptance;
pub mod rt13_loginhealth_o3_acceptance;
pub mod rt2d_cutover;
pub mod rt6a_f1_acceptance;
pub mod rt9c_catalog_prepare;
pub mod rt_list_table_per_artifact_kind_acceptance;
pub mod rt_policy_01_acceptance;
pub mod rtpinid_ff_binary;
pub mod ru3_papercuts_c_leader_retire_acceptance;
pub mod ru3_papercuts_d_agent_flag_acceptance;
pub mod ru3_scorecard_acceptance;
pub mod run_host_launch;
pub mod run_host_launch_mode_acceptance;
pub mod run_record_real_store;
pub mod runner_autostart;
pub mod runner_round_journal;
pub mod runner_turn_end;
pub mod runtime_history;
pub mod s_backup;
pub mod sandbox_init_cli;
pub mod sandbox_limits_cgroup;
pub mod sandbox_limits_disk_cli;
#[rustfmt::skip]
pub mod sandbox_limits_inside;
pub mod sandbox_limits_scoped_probes_cli;
pub mod sandbox_limits_scoped_tools;
pub mod sandbox_limits_spaces_cli;
#[cfg(windows)]
mod sandbox_probe_cli;
pub mod self_opt_ledger_findings_production;
pub mod self_opt_ledger_query_refusal;
pub mod selfopt_acceptance;
pub mod session_run_authority;
#[cfg(target_os = "linux")]
pub mod set_model_printed_repairs;
pub mod setup_admitted_message;
pub mod setup_timing_acceptance;
pub mod shared_provider_status_pack;
pub mod simp_egress;
pub mod skills_flow_real;
#[cfg(target_os = "linux")]
pub mod slim_macos_podman_acceptance;
#[cfg(target_os = "linux")]
pub mod slim_server_mcp_acceptance;
pub mod sockpath_acceptance;
pub mod space_limits_acceptance;
pub mod spawn_agent_real;
pub mod spec_pm01_composition_acceptance;
pub mod spec_pm09_project_memory_acceptance;
pub mod sr_dp_15_acceptance;
pub mod sr_dp_16_acceptance;
pub mod sr_pf_06_acceptance;
pub mod sr_pf_20_acceptance;
pub mod sr_pf_25_office_acceptance;
pub mod sr_pf_33_wiki_acceptance;
pub mod sr_pm16_acceptance;
pub mod sr_rp_03_acceptance;
pub mod sr_rp_04_s1_acceptance;
pub mod sr_rp_05_acceptance;
pub mod sr_rp_14_acceptance;
pub mod sr_wf12_rework_ladder_acceptance;
pub mod sr_wf13_promote_bisect_acceptance;
pub mod sr_wf_14_acceptance;
#[cfg(target_os = "linux")]
pub mod storage_sweep_step;
pub mod task_close_cli;
pub mod task_create_acceptance;
pub mod terminal_reply_display;
#[cfg(target_os = "linux")]
pub mod tmpleak_broker;
pub mod todo_plugins_a_acceptance;
pub mod todo_setup_acceptance;
pub mod token_capture_01_acceptance;
mod tokensave_output;
pub mod tool_server_sandbox;
pub mod u_auto_terminal_notice;
pub mod u_c4_messages_d_recovery_journal;
pub mod u_role_research_report;
pub mod u_verdict_intake;
pub mod udb12_tier2_acceptance;
pub mod udb1_library_registry;
pub mod udb2_library_index;
pub mod udb3_keyword_acceptance;
pub mod udb3_keyword_app;
pub mod udb5_hybrid_acceptance;
pub mod udb5_scope_upgrade;
pub mod udb6_mcp_acceptance;
#[cfg(feature = "pdf")]
pub mod udb9_pdf;
pub mod uninst_win_01_acceptance;
#[cfg(target_os = "linux")]
mod uninstall_program;
#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    target_env = "gnu",
    debug_assertions,
    feature = "test-runtime"
))]
mod update_program;
pub mod usage_admission_real;
pub mod user_red_list_acceptance;
pub mod vectorget_acceptance;
pub mod version_installed;
pub mod wf_check_acceptance;
pub mod wf_int_round2;
pub mod wf_int_round3;
pub mod wf_join_break;
pub mod wf_join_flow;
pub mod wf_pool_pace;
pub mod wf_review_parts;
pub mod wf_worker_precheck;
pub mod win_agent_01_acceptance;
pub mod win_check_context_route_acceptance;
pub mod win_cmds_01_acceptance;
pub mod win_cmds_02_acceptance;
pub mod win_first_run;
pub mod win_leader_01_acceptance;
pub mod win_parity_01_acceptance;
pub mod win_prod_path;
#[cfg(windows)]
pub mod win_rt_acl_acceptance;
pub mod win_runner_01a_acceptance;
pub mod win_runner_01b_acceptance;
pub mod win_runner_01c_acceptance;
#[cfg(windows)]
pub mod win_sandbox_install;
pub mod win_session_01_acceptance;
pub mod win_storage39_abspath_acceptance;
pub mod win_verified_endpoints;
pub mod win_worker_cli_01_acceptance;
pub mod winacc_rt_muse_acceptance;
pub mod winfix_misc_version_acceptance;
pub mod winfix_pathnorm_acceptance;
pub mod winfix_posixfix_acceptance;
pub mod winlift_acl;
pub mod winlift_admit;
pub mod winlift_deferred;
pub mod winlift_g1c_review_acceptance;
pub mod winlift_g23_muse_bind_acceptance;
pub mod winlift_g5a_egress_acceptance;
pub mod winlift_git;
#[cfg(windows)]
pub mod winlift_job_trace;
pub mod winlift_pipe;
pub mod winlift_retained;
pub mod winlift_route;
pub mod winlift_routing;
#[cfg(all(windows, target_arch = "x86_64"))]
mod winlift_session;
pub mod winrf_codex_login_acceptance;
pub mod wire_setup_skills_acceptance;
pub mod wire_setup_skills_embedded_acceptance;
pub mod wn_05_autostart_acceptance;
pub mod worker_git_copy_real;
pub mod writer_worktree_real;
pub mod wrt03_launch_env_acceptance;
pub mod wsl_acceptance;

#[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
mod stall_zero_dispatch;
#[cfg(all(target_os = "linux", feature = "stall-zero-c"))]
mod stall_zero_results;
#[cfg(all(target_os = "linux", feature = "stall-zero-b"))]
mod stall_zero_runner;

mod n04_due_retention_acceptance;
mod stall_zero_shared;

#[cfg(target_os = "linux")]
mod firstsetup_acceptance;
mod grokreal_acceptance;
#[cfg(unix)]
#[path = "../../../foundation/tests/quote_shell.rs"]
mod quote_shell;
pub mod redact_acceptance;
#[cfg(target_os = "linux")]
mod review_fail_verify;
pub mod web_fetch_cli;
#[cfg(target_os = "linux")]
mod worker_done_report;
#[cfg(target_os = "linux")]
mod worker_unreported;

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
mod testclock2_load;
