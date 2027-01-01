//! ACCEPTANCE: test switches do nothing in a release-shaped.
//! build. The plain `wefton` binary (no `test-runtime` feature) must not
//! even name the gated test variables, so no environment can flip them. A
//! gated switch whose read loses its `#[cfg(feature = "test-runtime")]`
//! turns the first test red. Compiled out of the test-runtime suite,
//! whose binary names them on purpose.

/// Every test-only switch the product gates. A name that stops
/// being read anywhere must leave this list (the second test enforces it).
const GATED_TEST_VARS: &[&str] = &[
    "WEFTON_CANARY_PLANT_WRITE_FAULT",
    "WEFTON_OPT_M15_COUNT",
    "WEFTON_OPT_M15_FORCE_FULL",
    "WEFTON_HANDOVER_DIE_AFTER",
    "WEFTON_HANDOVER_STOP_AFTER",
    "WEFTON_HANDOVER_STOP_DIR",
    "WEFTON_PDFIUM_LIB",
    "WEFTON_OPENVINO_LIB",
];

#[cfg(not(feature = "test-runtime"))]
fn named_switches(bytes: &[u8]) -> Vec<&'static str> {
    use std::io::BufRead as _;

    // Search raw bytes, including strings embedded in non-UTF-8 sections.
    // skip_until uses the standard library's byte search even in debug builds.
    let mut found = Vec::new();
    for &var in GATED_TEST_VARS {
        let (&first, rest) = var.as_bytes().split_first().unwrap();
        let mut input = bytes;
        while input.skip_until(first).unwrap() != 0 {
            if input.starts_with(rest) {
                found.push(var);
                break;
            }
        }
    }
    found
}

#[cfg(not(feature = "test-runtime"))]
#[test]
fn plain_binary_names_no_test_switch() {
    use std::io::Read as _;

    // Also exercise hits at the last possible offset, after a false prefix.
    for &var in GATED_TEST_VARS {
        let mut planted = b"\xffW".to_vec();
        planted.extend_from_slice(var.as_bytes());
        assert_eq!(named_switches(&planted), [var]);
    }
    const MAX_BYTES: u64 = 512 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(env!("CARGO_BIN_EXE_wefton"))
        .unwrap()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .expect("built wefton binary reads");
    assert!(bytes.len() as u64 <= MAX_BYTES && !bytes.is_empty());
    let found = named_switches(&bytes);
    // NOTE: no generic `WEFTON_TEST_*` check here. Dozens of older test
    // seams in product code still read that prefix ungated (runner_unit,
    // check_launch_linux, ...); gating them all is a later goal, listed
    // in the report. This test guards the eight switches this goal gates.
    assert!(
        found.is_empty(),
        "test switches named by the plain binary: {found:?}"
    );
}

#[test]
fn gated_list_names_only_live_switches() {
    // The workspace root from this crate's manifest dir.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let mut missing = Vec::new();
    for var in GATED_TEST_VARS {
        // A switch is live when product code reads it: hits in this file
        // itself or under a tests/ dir (the suites that SET the switch)
        // do not count.
        let mut seen = false;
        let mut stack = vec![root.join("crates")];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).expect("crates read");
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && path
                        .file_name()
                        .is_some_and(|name| name != "env_switch_tripwire.rs")
                    && !path
                        .components()
                        .any(|part| part.as_os_str() == "tests" || part.as_os_str() == "testkit")
                    && std::fs::read_to_string(&path)
                        .unwrap_or_default()
                        .contains(var)
                {
                    seen = true;
                    break;
                }
            }
            if seen {
                break;
            }
        }
        if !seen {
            missing.push(var.to_string());
        }
    }
    assert!(
        missing.is_empty(),
        "gated switches no longer read in product code (drop them from the list): {missing:?}"
    );
}
