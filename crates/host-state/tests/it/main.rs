#![allow(missing_docs)]

#[path = "../../../../tools/test-support/case_on_panic.rs"]
mod case_on_panic;

pub mod credstore_acceptance;
pub mod f_f_host_state_213_credentials;
pub mod f_f_host_state_213_registration;
pub mod int_f_host_state_181_deferred;
pub mod int_f_host_state_181_login;
pub mod int_f_host_state_181_pointer;
pub mod int_f_host_state_181_registration;
#[cfg(target_os = "linux")]
pub mod run_locks_real;
#[cfg(target_os = "linux")]
pub mod scratch_mount;
pub mod todo_host_state_acceptance;
pub mod u_c5_bound_data_root;
pub mod u_c5_host_state_c_data_dir_state_read;
pub mod u_c5_hs_adapter_ctor;
pub mod u_c5_hs_disk_space;
pub mod u_c5_hs_fs_native_vi;
pub mod u_c5_hs_fs_readonly;
pub mod u_c5_hs_fsb1;
pub mod u_c5_hs_fsb2;
pub mod u_c5_hs_fsb2_extra;
pub mod u_c5_hs_fsid;
pub mod u_c5_hs_listkind;
pub mod u_c5_hs_real_path;
pub mod u_c5_sa_folder;
pub mod u_c5_sa_setup;
pub mod u_c5_sa_token;
pub mod u_c_stubs_signin_binding;
pub mod u_n01_check_copy_b;
pub mod u_n01_hsfs_readable_dir;
pub mod winfix_misc_login_acceptance;
pub mod winfix_pathnorm_acceptance;
pub mod winfix_symlink_acceptance;

#[path = "u_c5_hs_fsb2_common/mod.rs"]
mod u_c5_hs_fsb2_common;

mod link_fixture;
