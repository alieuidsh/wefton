#![cfg(target_os = "linux")]

use super::fixtures::{Fixture, expected_error, private_error};
use std::sync::Arc;
use wefton_feature_ports::signin::SigninService;

const READY: &str = "capprobe-v1:1081b95e222dc1374b2f51aa8ddd3d3b06c2b6ff9a9c58c3498d8ccb3d83f8d5";
fn read(
    f: &Arc<Fixture>,
    runtime: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let service: Arc<dyn SigninService> = f.clone();
    crate::app_entry::principal::read_principal(&Arc::downgrade(&service), runtime)
}
pub(super) fn app_principal_ready() -> bool {
    let f = Arc::new(Fixture::ready());
    let bytes = crate::app_entry::principal::principal_bytes(
        "test-runtime",
        std::path::Path::new("/fake/login"),
    );
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    read(&f, "test-runtime") == Ok(READY.into())
        && hex
            == "63617070726f62652d7072696e636970616c2d763100000000000000000c746573742d72756e74696d65002f66616b652f6c6f67696e"
        && f.counts(1, 1)
}
fn failure(f: Fixture, status: usize) -> bool {
    let f = Arc::new(f);
    read(&f, "test-runtime") == Err(expected_error()) && f.counts(1, status)
}
pub(super) fn app_principal_not_ready() -> bool {
    let mut f = Fixture::ready();
    f.status.as_mut().unwrap().signed_in = false;
    failure(f, 1)
}
pub(super) fn app_principal_no_folder() -> bool {
    let mut f = Fixture::ready();
    f.plan.as_mut().unwrap().login_dir = None;
    failure(f, 0)
}
pub(super) fn app_principal_plan_error() -> bool {
    let mut f = Fixture::ready();
    f.plan = Err(private_error());
    failure(f, 0)
}
pub(super) fn app_principal_status_error() -> bool {
    let mut f = Fixture::ready();
    f.status = Err(private_error());
    failure(f, 1)
}
pub(super) fn app_principal_runtime_partition() -> bool {
    let f = Arc::new(Fixture::ready());
    read(&f, "test-runtime-2")
        == Ok("capprobe-v1:3e5e37ae9386686da12e8e1de53709753adc47bd9ae934bf6db7973b9f586c9a".into())
        && read(&f, "test-runtime") == Ok(READY.into())
        && f.counts(2, 2)
}
pub(super) fn app_principal_raw_bytes() -> bool {
    use std::os::unix::ffi::OsStringExt;
    let mut f = Fixture::ready();
    f.plan.as_mut().unwrap().login_dir =
        Some(std::ffi::OsString::from_vec(b"/fake/login\xff".to_vec()).into());
    let f = Arc::new(f);
    let actual = read(&f, "test-runtime");
    actual
        == Ok("capprobe-v1:5d8828dd704fb8cb6f4da69afe144d18df72f287e01dbc2b336b341a2f2fa501".into())
        && actual.as_ref().map(|s| s.len()) == Ok(76)
        && f.counts(1, 1)
}

pub(super) fn app_principal_owner_dropped() -> bool {
    let fixture = Arc::new(Fixture::ready());
    let service: Arc<dyn SigninService> = fixture.clone();
    let weak = Arc::downgrade(&service);
    drop(service);
    drop(fixture);
    crate::app_entry::principal::read_principal(&weak, "test-runtime") == Err(expected_error())
}
