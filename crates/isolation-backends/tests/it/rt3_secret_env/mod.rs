#![cfg(target_os = "linux")]

mod cases_a;
mod cases_b;
mod fakes;
mod fixtures;
mod helpers;

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}
