//! ACCEPTANCE:
use base64::Engine as _;
use sha2::{Digest, Sha512};
use wefton_artifacts::native_release::{AcquisitionAdapter, table_adapter_from_text};

fn stage_dir(name: &str) -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new(&format!("wefton-winfix-misc-{name}"))
}

fn host_row(source_kind: &str, url: &str, sri: &str, entry: &str, max_bytes: u64) -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    serde_json::json!([{
        "runtime_id": "rt.pin",
        "channel": "stable",
        "version": "1",
        "source_kind": source_kind,
        "artifacts": [{
            "os": os,
            "arch": arch,
            "url": url,
            "sri": sri,
            "triple": format!("{arch}-{os}-wefton-test"),
            "windows": os == "windows",
            "max_bytes": max_bytes,
            "entry": entry,
        }],
    }])
    .to_string()
}

fn placement_adapter(bytes: &[u8], name: &str) -> std::sync::Arc<dyn AcquisitionAdapter> {
    let sri = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    );
    let text = host_row(
        "https_binary",
        "https://example.com/winfix-misc",
        &sri,
        name,
        bytes.len() as u64,
    );
    table_adapter_from_text(&text, "rt.pin").expect("host table adapter confirms")
}

#[test]
fn winfix_misc_adapter_confirms_host_from_lexical_stage() {
    let bytes = b"winfix-misc-binary-bytes";
    let adapter = placement_adapter(bytes, "winfix-placed");
    let dir = stage_dir("adapter");
    let download = dir.join("download");
    std::fs::write(&download, bytes).unwrap();
    let staged = adapter
        .extract(&dir, std::slice::from_ref(&download))
        .expect("lexical stage download stages");
    let expected = std::fs::canonicalize(&dir).unwrap().join("winfix-placed");
    assert_eq!(staged.executable, expected);
    assert_eq!(staged.launcher, expected);
    assert!(staged.dependencies.is_empty());
    assert_eq!(std::fs::read(&staged.executable).unwrap(), bytes);
}

#[test]
fn winfix_misc_adapter_still_refuses_outside_stage() {
    let bytes = b"winfix-misc-binary-bytes";
    let adapter = placement_adapter(bytes, "winfix-placed");
    let dir = stage_dir("adapter-outside");
    let elsewhere = stage_dir("adapter-elsewhere");
    let download = elsewhere.join("download");
    std::fs::write(&download, bytes).unwrap();
    assert!(
        adapter
            .extract(&dir, std::slice::from_ref(&download))
            .is_err()
    );
    assert!(!dir.join("winfix-placed").exists());
}
