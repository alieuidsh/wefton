#[expect(
    dead_code,
    reason = "The integration fixture imports the private I/O module for copy_stream fault injection. The adapter is exercised through the library."
)]
#[path = "../../src/http_transfer/transfer_io.rs"]
mod transfer_io;
#[path = "../../src/http_transfer/transfer_policy.rs"]
mod transfer_policy;

mod cancellation;
mod fetch_rules;
mod hosts;
mod matrix;
mod server;
mod stage;
mod support;
mod transfer;

#[test]
fn n01_transfer_abc() {
    assert!(transfer::n01_transfer_abc());
}

#[cfg(unix)]
#[test]
fn n01_transfer_staged_file_is_owner_only() {
    assert!(transfer::n01_transfer_staged_file_is_owner_only());
}

#[cfg(unix)]
#[test]
fn n01_transfer_pinned_staging_is_owner_only() {
    assert!(transfer::n01_transfer_pinned_staging_is_owner_only());
}

#[test]
fn n01_transfer_below_bound() {
    assert!(transfer::n01_transfer_below_bound());
}

#[test]
fn n01_transfer_over_bound() {
    assert!(transfer::n01_transfer_over_bound());
}

#[test]
fn n01_transfer_redirect() {
    assert!(transfer::n01_transfer_redirect());
}

#[test]
fn n01_transfer_status_404() {
    assert!(transfer::n01_transfer_status_404());
}

#[test]
fn n01_transfer_status_410() {
    assert!(transfer::n01_transfer_status_410());
}

#[test]
fn n01_transfer_status_500() {
    assert!(transfer::n01_transfer_status_500());
}

#[test]
fn n01_transfer_expired() {
    assert!(transfer::n01_transfer_expired());
}

#[test]
fn n01_transfer_absolute_expired() {
    assert!(transfer::n01_transfer_absolute_expired());
}

#[test]
fn n01_transfer_stall_control() {
    assert!(transfer::n01_transfer_stall_control());
}

#[test]
fn n01_transfer_stall_timeout() {
    assert!(transfer::n01_transfer_stall_timeout());
}

#[test]
fn n01_transfer_read_failure() {
    assert!(transfer::n01_transfer_read_failure());
}

#[test]
fn n01_transfer_stage_not_directory() {
    assert!(transfer::n01_transfer_stage_not_directory());
}

#[test]
fn n01_hosts_admitted() {
    assert!(hosts::n01_hosts_admitted());
}

#[test]
fn n01_hosts_empty() {
    assert!(hosts::n01_hosts_empty());
}

#[test]
fn n01_hosts_wrong_host() {
    assert!(hosts::n01_hosts_wrong_host());
}

#[test]
fn n01_hosts_wrong_port() {
    assert!(hosts::n01_hosts_wrong_port());
}

#[test]
fn n01_hosts_bare_explicit_port() {
    assert!(hosts::n01_hosts_bare_explicit_port());
}

#[test]
fn n01_hosts_cancel_control() {
    assert!(hosts::n01_hosts_cancel_control());
}

#[test]
fn n01_hosts_cancelled() {
    assert!(hosts::n01_hosts_cancelled());
}

#[test]
fn n01_hosts_chunk_control() {
    assert!(cancellation::n01_hosts_chunk_control());
}

#[test]
fn n01_hosts_cancel_between_chunks() {
    assert!(cancellation::n01_hosts_cancel_between_chunks());
}

#[test]
fn n01_hosts_chunk_over_bound() {
    assert!(cancellation::n01_hosts_chunk_over_bound());
}

#[test]
fn n01_transfer_connect_failure() {
    assert!(transfer::n01_transfer_connect_failure());
}

#[test]
fn n01_transfer_no_progress() {
    assert!(transfer::n01_transfer_no_progress());
}

#[test]
fn n01_copy_stream_success() {
    assert!(transfer::n01_copy_stream_success());
}

#[test]
fn n01_copy_stream_write_failure() {
    assert!(transfer::n01_copy_stream_write_failure());
}

#[test]
fn n01_source_https() {
    assert!(matrix::n01_source_https());
}

#[test]
fn n01_source_http_public() {
    assert!(matrix::n01_source_http_public());
}

#[test]
fn n01_source_file() {
    assert!(matrix::n01_source_file());
}

#[test]
fn n01_source_data() {
    assert!(matrix::n01_source_data());
}

#[test]
fn n01_source_empty() {
    assert!(matrix::n01_source_empty());
}

#[test]
fn n01_source_whitespace() {
    assert!(matrix::n01_source_whitespace());
}

#[test]
fn n01_source_unicode() {
    assert!(matrix::n01_source_unicode());
}

#[test]
fn n01_source_userinfo() {
    assert!(matrix::n01_source_userinfo());
}

#[test]
fn n01_source_relative() {
    assert!(matrix::n01_source_relative());
}

#[test]
fn n01_source_extra_query() {
    assert!(matrix::n01_source_extra_query());
}

#[test]
fn n01_source_duplicate_query() {
    assert!(matrix::n01_source_duplicate_query());
}

#[test]
fn n01_https_tls_attempt() {
    assert!(transfer::n01_https_tls_attempt());
}

#[test]
fn n01_hosts_empty_entry() {
    assert!(hosts::n01_hosts_empty_entry());
}

#[test]
fn n01_hosts_whitespace_entry() {
    assert!(hosts::n01_hosts_whitespace_entry());
}

#[test]
fn n01_hosts_unicode_entry() {
    assert!(hosts::n01_hosts_unicode_entry());
}

#[test]
fn n01_hosts_malformed_entry() {
    assert!(hosts::n01_hosts_malformed_entry());
}

#[test]
fn n01_hosts_duplicates() {
    assert!(hosts::n01_hosts_duplicates());
}

#[test]
fn n01_hosts_case_control() {
    assert!(hosts::n01_hosts_case_control());
}

#[test]
fn n01_hosts_case_difference() {
    assert!(hosts::n01_hosts_case_difference());
}

#[test]
fn n01_hosts_implicit_port() {
    assert!(hosts::n01_hosts_implicit_port());
}

#[test]
fn n01_hosts_implicit_named_port() {
    assert!(hosts::n01_hosts_implicit_named_port());
}

#[test]
fn n01_hosts_unrestricted() {
    assert!(hosts::n01_hosts_unrestricted());
}

#[test]
fn n01_max_exact() {
    assert!(transfer::n01_max_exact());
}

#[test]
fn n01_max_zero_empty() {
    assert!(matrix::n01_max_zero_empty());
}

#[test]
fn n01_max_zero_byte() {
    assert!(matrix::n01_max_zero_byte());
}

#[test]
fn n01_max_u64() {
    assert!(matrix::n01_max_u64());
}

#[test]
fn n01_body_empty() {
    assert!(matrix::n01_body_empty());
}

#[test]
fn n01_body_short() {
    assert!(matrix::n01_body_short());
}

#[test]
fn n01_body_whitespace() {
    assert!(matrix::n01_body_whitespace());
}

#[test]
fn n01_body_unicode() {
    assert!(matrix::n01_body_unicode());
}

#[test]
fn n01_body_zero() {
    assert!(matrix::n01_body_zero());
}

#[test]
fn n01_body_duplicates() {
    assert!(matrix::n01_body_duplicates());
}

#[test]
fn n01_body_empty_text() {
    assert!(matrix::n01_body_empty_text());
}

#[test]
fn n01_body_absent() {
    assert!(matrix::n01_body_absent());
}

#[test]
fn n01_body_extra_trailer() {
    assert!(matrix::n01_body_extra_trailer());
}

#[test]
fn n01_body_bound_below() {
    assert!(matrix::n01_body_bound_below());
}

#[test]
fn n01_body_bound_exact() {
    assert!(matrix::n01_body_bound_exact());
}

#[test]
fn n01_body_bound_above() {
    assert!(matrix::n01_body_bound_above());
}

#[test]
fn n01_body_stream_error() {
    assert!(matrix::n01_body_stream_error());
}

#[test]
fn n01_stage_existing() {
    assert!(matrix::n01_stage_existing());
}

#[test]
fn n01_stage_empty() {
    assert!(matrix::n01_stage_empty());
}

#[test]
fn n01_stage_whitespace() {
    assert!(matrix::n01_stage_whitespace());
}

#[test]
fn n01_stage_missing() {
    assert!(matrix::n01_stage_missing());
}

#[test]
fn n01_stage_unknown() {
    assert!(matrix::n01_stage_unknown());
}

#[test]
fn n01_stage_unicode() {
    assert!(matrix::n01_stage_unicode());
}

#[test]
fn n01_deadline_absolute_none() {
    assert!(matrix::n01_deadline_absolute_none());
}

#[test]
fn n01_deadline_unverified_absolute() {
    assert!(matrix::n01_deadline_unverified_absolute());
}

#[test]
fn n01_deadline_before_epoch() {
    assert!(matrix::n01_deadline_before_epoch());
}

#[test]
fn n01_deadline_earlier_control() {
    assert!(matrix::n01_deadline_earlier_control());
}

#[test]
fn n01_deadline_earlier() {
    assert!(matrix::n01_deadline_earlier());
}

#[test]
fn n01_deadline_huge() {
    assert!(matrix::n01_deadline_huge());
}

#[test]
fn n01_clock_verified() {
    assert!(matrix::n01_clock_verified());
}

#[test]
fn n01_clock_unconfirmed() {
    assert!(matrix::n01_clock_unconfirmed());
}

#[test]
fn n01_deadline_operation_id_ordinary() {
    assert!(matrix::n01_deadline_operation_id_ordinary());
}

#[test]
fn n01_deadline_operation_id_empty() {
    assert!(matrix::n01_deadline_operation_id_empty());
}

#[test]
fn n01_deadline_operation_id_whitespace() {
    assert!(matrix::n01_deadline_operation_id_whitespace());
}

#[test]
fn n01_deadline_operation_id_unknown() {
    assert!(matrix::n01_deadline_operation_id_unknown());
}

#[test]
fn n01_deadline_operation_id_unicode() {
    assert!(matrix::n01_deadline_operation_id_unicode());
}

#[test]
fn n01_deadline_phase_ordinary() {
    assert!(matrix::n01_deadline_phase_ordinary());
}

#[test]
fn n01_deadline_phase_empty() {
    assert!(matrix::n01_deadline_phase_empty());
}

#[test]
fn n01_deadline_phase_whitespace() {
    assert!(matrix::n01_deadline_phase_whitespace());
}

#[test]
fn n01_deadline_phase_unknown() {
    assert!(matrix::n01_deadline_phase_unknown());
}

#[test]
fn n01_deadline_phase_unicode() {
    assert!(matrix::n01_deadline_phase_unicode());
}

#[test]
fn n01_cancellation_none() {
    assert!(cancellation::n01_cancellation_none());
}

#[test]
fn n01_user_agent_product() {
    assert!(fetch_rules::n01_user_agent_product());
}

#[test]
fn n01_redirect_allowed() {
    assert!(fetch_rules::n01_redirect_allowed());
}

#[test]
fn n01_redirect_undeclared() {
    assert!(fetch_rules::n01_redirect_undeclared());
}

#[test]
fn n01_redirect_second_hop() {
    assert!(fetch_rules::n01_redirect_second_hop());
}

#[test]
fn n01_redirect_private_target() {
    assert!(fetch_rules::n01_redirect_private_target());
}
