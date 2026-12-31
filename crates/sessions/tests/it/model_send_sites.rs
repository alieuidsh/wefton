//! Every place that sends a turn to a model is listed here with the gate it
//! passes. A new one fails this test until it goes through a gate.

use std::path::{Path, PathBuf};

/// File under `crates/`, number of send calls, and why each may send.
const SENDERS: &[(&str, usize)] = &[
    // The session turn: admission, budget and holds ran before it.
    ("sessions/src/turn_dispatch.rs", 2),
    // Synchronous adapters delegate from the observed transport entry.
    ("execution-ports/src/transport.rs", 1),
    // Forwarders below the session turn.
    ("wefton/src/app_entry/native_runtime_router.rs", 2),
    // The pi turn's relay holder: it opens the turn's relay, delegates the
    // turn to the inner transport, then maps the ending. The session turn
    // above it ran admission, budget and holds.
    ("wefton/src/app_entry/pi_factory.rs", 2),
    // Outside a session: `sessions/src/outside_turn.rs` admits it.
    ("wefton/src/app_entry/tier2_runtime.rs", 1),
];

/// Direct calls that are not a turn: `api-route check`, one small request
/// that a person starts, is told is billed, and that a release build refuses;
/// and the live-provider routing trial, which main starts by hand with real
/// keys through its own capped relays and which only test builds contain.
const PERSON_CHECKS: &[&str] = &[
    "wefton/src/api_route_command.rs",
    "wefton/src/app_entry/oxroute_live.rs",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                rust_files(&path, out);
            }
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
            out.push(path);
        }
    }
}

#[test]
fn every_model_send_goes_through_a_gate() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(&crates).unwrap().flatten() {
        // The transports are the senders' other end; testkit only tests.
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "transports" || name == "testkit" {
            continue;
        }
        let mut files = Vec::new();
        rust_files(&entry.path().join("src"), &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or("");
            // A paid provider is called directly only by the gateway, which
            // forwards a request of a turn that was already admitted.
            if name != "gateway" && !PERSON_CHECKS.iter().any(|check| file.ends_with(check)) {
                for url in ["/v1/messages", "/v1/responses", "/chat/completions"] {
                    assert!(
                        !code.contains(url),
                        "{}: names a paid model endpoint ({url}) outside the gate",
                        file.display()
                    );
                }
            }
            let sends = code
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .filter(|line| {
                    line.contains(".send_turn(") || line.contains(".send_turn_observed(")
                })
                .count();
            if sends > 0 {
                let relative = file
                    .strip_prefix(&crates)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                found.insert(relative, sends);
            }
        }
    }
    let expected: std::collections::BTreeMap<String, usize> = SENDERS
        .iter()
        .map(|(file, count)| ((*file).to_owned(), *count))
        .collect();
    assert_eq!(
        found, expected,
        "a model turn is sent from a new place: send it through a gate, then list it here"
    );
}
