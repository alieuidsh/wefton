//! ACCEPTANCE:
//! The parser protocol is available even where find and index are unregistered.
use std::path::PathBuf;

#[cfg(windows)]
crate::bwrap_skip::skip!(real_iso_parse_child_protocol);

#[cfg(not(windows))]
#[test]
fn real_iso_parse_child_protocol() {
    #[cfg(target_os = "linux")]
    if !crate::bwrap_probe::available() {
        return;
    }
    parse_child_protocol();
}

// Keep protocol coverage on Windows without claiming sandbox coverage.
#[cfg_attr(windows, test)]
fn parse_child_protocol() {
    let runner = wefton_code_index::bounds::ChildParserRunner::for_wefton_binary(
        PathBuf::from(env!("CARGO_BIN_EXE_wefton")),
        &wefton_code_index::bounds::IndexBounds::default(),
    );
    let outcome = runner.parse_isolated("src/engine.rs", b"pub fn alpha() {}\n");
    assert!(
        matches!(
            outcome,
            wefton_code_index::structure::ExtractionOutcome::Extracted { ref language, ref symbols, .. }
                if language == "rust" && symbols.iter().any(|s| s.name == "alpha")
        ),
        "real --wefton-code-parse-child must extract Rust symbols over isolated stdio; got {outcome:?}"
    );
    let unsup_outcome = runner.parse_isolated("README.xyz", b"plain text\n");
    assert!(
        matches!(
            unsup_outcome,
            wefton_code_index::structure::ExtractionOutcome::UnsupportedLanguage
        ),
        "unsupported extension must report UnsupportedLanguage; got {unsup_outcome:?}"
    );
    let pid = {
        use wefton_code_index::structure::StructureExtractor;
        let session = wefton_code_index::bounds::IsolatedParserSession::for_wefton_binary(
            PathBuf::from(env!("CARGO_BIN_EXE_wefton")),
            &wefton_code_index::bounds::IndexBounds::default(),
        );
        let batch_out = session.extract("src/engine.rs", b"pub fn batch_alpha() {}\n");
        assert!(
            matches!(
                batch_out,
                wefton_code_index::structure::ExtractionOutcome::Extracted { ref language, ref symbols, .. }
                    if language == "rust" && symbols.iter().any(|s| s.name == "batch_alpha")
            ),
            "IsolatedParserSession batch child must extract Rust symbols; got {batch_out:?}"
        );
        session.child_pid().expect("batch parser remains active")
    };
    assert_ne!(pid, 0);
    #[cfg(target_os = "linux")]
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "isolated parser child pid {pid} leaked after session drop"
    );
}
