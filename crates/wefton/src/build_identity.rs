//! The one place that answers "which source built this program": the
//! `version` command and every `status --json` writer call
//! [`version_info`], so both published programs (the main-workspace binary
//! and the engine binary, which compiles the same `main.rs`) report the
//! same revision. The build stamps come from this library's own build
//! script, so they are present whichever binary links the library.

use wefton_cli::cli_version_status::{
    GitIdentity, VersionInfo, parse_build_info, probe_archive, version_without_source,
};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary, PinnedEntry};

fn install_source() -> Option<Box<dyn FilesystemBoundary>> {
    let executable = std::env::current_exe().ok()?;
    let root = executable.parent()?.to_path_buf();
    let pin = wefton_host_state::fs_identity::checked_path(&root, false).ok()?;
    let identity = pin.identity()?;
    wefton_host_state::fs_boundary::acquire_filesystem_boundary(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: identity,
    })
    .ok()
}

/// The sequence of a signed runtime-list envelope: the `sequence` inside
/// its base64 payload. Anything malformed reads as `None`, like no list.
pub fn list_sequence_of_envelope(envelope: &[u8]) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_slice(envelope).ok()?;
    let payload = value.get("payload")?.as_str()?;
    use base64::Engine as _;
    let document: serde_json::Value = serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(payload)
            .ok()?,
    )
    .ok()?;
    document.get("sequence")?.as_u64()
}

/// The sequence of the runtime list this binary embeds (`None` when it
/// embeds none). The build copies `assets/runtime-list.envelope.json` next
/// to the compiled crate, or an empty file when the tree has no envelope.
fn embedded_list_sequence() -> Option<u64> {
    list_sequence_of_envelope(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/runtime-list.envelope.json"
    )))
}

/// The program's version, browser and source revision for `args`
/// (validated like the `version` command's own arguments).
pub fn version_info(args: &[String]) -> Result<VersionInfo, WeftonError> {
    version_info_for_engine(args, crate::browser_embedded::version_engine())
}

fn version_info_for_engine(
    args: &[String],
    engine: Option<String>,
) -> Result<VersionInfo, WeftonError> {
    let mut info = version_without_source(args, env!("CARGO_PKG_VERSION"))?;
    info.browser = engine;
    info.list_sequence = embedded_list_sequence();
    if let (Some(commit), Some(describe)) = (
        option_env!("WEFTON_BUILD_COMMIT"),
        option_env!("WEFTON_BUILD_DESCRIBE"),
    ) {
        info.git = Some(GitIdentity {
            commit: commit.into(),
            describe: describe.into(),
        });
        info.note = None;
    } else {
        let archive = option_env!("WEFTON_BUILD_ARCHIVE")
            .and_then(parse_build_info)
            .or_else(|| install_source().and_then(|files| probe_archive(&*files).ok().flatten()));
        if let Some(archive) = archive {
            info.source_archive = Some(archive);
            info.note = None;
        }
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_info_with_declared_engine_reports_it() {
        let info =
            version_info_for_engine(&[], Some(crate::browser_embedded::ENGINE_NAME.to_owned()))
                .unwrap();
        assert_eq!(
            info.browser.as_deref(),
            Some(crate::browser_embedded::ENGINE_NAME)
        );
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        // This test binary has no engine. The simulated build must not change it.
        assert_eq!(version_info(&[]).unwrap().browser, None);
    }

    #[test]
    fn version_info_rejects_help_like_the_command() {
        let args = ["--help".to_string()];
        assert!(version_info(&args).is_err());
    }

    #[test]
    fn envelope_sequence_reads_the_payload_or_nothing() {
        use base64::Engine as _;
        let payload =
            base64::engine::general_purpose::STANDARD.encode(br#"{"sequence": 5, "clis": []}"#);
        let envelope = format!(r#"{{"key_id": "k", "payload": "{payload}", "signature": "s"}}"#);
        assert_eq!(list_sequence_of_envelope(envelope.as_bytes()), Some(5));
        assert_eq!(list_sequence_of_envelope(b""), None);
        assert_eq!(list_sequence_of_envelope(b"{}"), None);
        assert_eq!(
            list_sequence_of_envelope(br#"{"payload": "!!!", "sequence": 5}"#),
            None
        );
    }
}
