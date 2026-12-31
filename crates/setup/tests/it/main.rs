#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

pub mod install_fakes;
pub mod n01_r1b_front;
#[cfg(target_os = "linux")]
pub mod procleak_gate;
pub mod rf_w08_datadir_check_acceptance;
pub mod startup_choice_fakes;
pub mod u_c4_setup_a_startup_choice;
pub mod u_c4_setup_b_backend;
pub mod u_c4_setup_c_install;
pub mod u_c4_setup_c_install_path;
pub mod u_c4_setup_c_install_switch;
pub mod u_c4_setup_d_operations;
pub mod u_c4_setup_e_front;
