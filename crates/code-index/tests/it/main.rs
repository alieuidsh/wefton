//! ACCEPTANCE:
//! Single integration-test entry point for `wefton-code-index` (p04_testmerge).

mod bounds;
#[cfg(target_os = "linux")]
mod bwrap_probe;
#[cfg(windows)]
mod bwrap_skip;
mod extract_fixtures;
mod extract_fixtures_data;
mod extract_fixtures_data_b;
mod find_contract;
mod find_gaps;
mod incremental_equals_full;
mod linked_worktree;
mod never_indexed;
mod perf_build_config;
mod poison_isolation;
mod policy_and_ratio_cap;
mod policy_move_reindex;
mod prune_keeps_live;
mod publish_atomic;
mod r5_lock_and_deadline;
mod r6_paging;
mod real_use_slice1;
#[cfg(target_os = "linux")]
mod sandbox_exposure;
#[cfg(windows)]
mod sandbox_exposure {
    crate::bwrap_skip::skip!(
        real_iso_sandbox_exposure_real_bwrap_proves_isolation_and_readonly_immutable_queries
    );
}
#[cfg(target_os = "linux")]
mod sandbox_limits_parser_scoped;
mod savings_harness;
mod structure_resolver;
mod support;
mod text_equiv;
mod vectors_off_default;
