#![allow(missing_docs)]

pub mod acceptance;
pub mod acceptance_forecast;
pub mod acceptance_normalize;
pub mod acceptance_normalize_edges;
pub mod acceptance_notify_once;
pub mod acceptance_pace_line;
pub mod acceptance_pacing_slow;
pub mod acceptance_pacing_slow_edges;
pub mod acceptance_pacing_slow_inventory;
pub mod acceptance_read_parse;
pub mod acceptance_read_parse_edges;
pub mod acceptance_report;
pub mod acceptance_report_accounting;
pub mod acceptance_report_erratum;
pub mod brk_nopin_p1_actor;
pub mod f_f_usage_rules_35_deferred;
pub mod forecast_strategies;
pub mod todo_usage_rules_1_acceptance;

#[path = "common/normalize_fixture.rs"]
pub mod normalize_fixture;
