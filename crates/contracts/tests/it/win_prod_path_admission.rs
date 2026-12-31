//! ACCEPTANCE:

use wefton_contracts::runtime_list::resolve::{AdmissionKind, Target, resolve_launch};
use wefton_contracts::runtime_list::{LAUNCH_UNVERIFIED, production_floor};

#[test]
fn windows_floor_admits_the_signed_codex_executable() {
    let floor = production_floor().unwrap();
    let target = Target {
        runtime_id: "openai.codex",
        os: "windows",
        arch: "x86_64",
    };
    let sha = "2692c8c7bb2cf8b0aefe638741fc90236f4b824c59578ce84994f9de58200993";
    let codec = |protocol: &str| protocol == "openai.codex.app-server.v2";
    let admit =
        |digest: &str| resolve_launch(&floor, &[], &[], "unused", None, &target, digest, &codec);
    let identity = admit(sha).expect("the embedded floor admits the signed Windows executable");
    assert_eq!(identity.admission, AdmissionKind::Signed);
    assert_eq!(identity.version, "0.163.0");
    assert_eq!(identity.executable_relpath, "bin/codex.exe");
    assert_eq!(identity.executable_sha256, sha);
    assert_eq!(identity.helpers.len(), 2);
    let row = floor
        .block(target.runtime_id)
        .unwrap()
        .row_by_version(&identity.version, target.os, target.arch)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.npm_platform_version.as_deref(),
        Some("0.163.0-win32-x64")
    );
    assert_eq!(
        row.package_root.as_deref(),
        Some("package/vendor/x86_64-pc-windows-msvc")
    );
    let refusal =
        admit("399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215").unwrap_err();
    assert_eq!(
        (refusal.reason, refusal.field.as_str()),
        (LAUNCH_UNVERIFIED, "binary_hash")
    );
}
