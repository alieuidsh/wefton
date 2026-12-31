#![allow(missing_docs)]

pub mod dg_staging;
pub mod f_f_artifacts_234_probe;
mod fetch_regression;
pub mod lnx_d44_setup_fetch_a_engine;
pub mod lnx_d47_muse_vendor_fetch;
pub mod native_release_pin_acceptance;
pub mod p11_artverify_install;
pub mod p11_artverify_prod;
pub mod rt_list_01_release_coverage;
pub mod rt_list_table_zip_fs;
pub mod sr_pf_03_acceptance;
pub mod u_c4_artifacts_b2_native_release;
pub mod u_c4_artifacts_b2_native_release_b;
pub mod u_c4_artifacts_b2_native_switch;
pub mod u_c4_artifacts_b2_native_switch_b;
pub mod u_c4_artifacts_b2_native_switch_c;
pub mod u_n01_http_transfer;
pub mod winfix_misc_adapter_acceptance;

#[path = "common/switch_rig.rs"]
pub(crate) mod switch_rig;

#[path = "common/release_rig.rs"]
pub(crate) mod release_rig;

#[path = "common/case_name.rs"]
pub(crate) mod case_name;

use wefton_artifacts as product;
#[path = "common/stage_paths.rs"]
mod stage_paths;
