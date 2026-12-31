//! Secrets never leave through command output, and every path that carries a
//! coding tool's text goes through the one scrubber. All values are made up.

use std::path::Path;

fn made_up_key() -> String {
    ["sk-", "ant-api03-1111111111111111111111111111"].concat()
}

fn calls_turn(text: &str) -> bool {
    [
        ".send_turn(",
        ".send_turn_with_acceptance(",
        ".send_turn_observed(",
    ]
    .iter()
    .any(|call| text.contains(call))
}

#[test]
fn guard_recognizes_turn_calls() {
    assert!(calls_turn("transport.send_turn(&request, callback)"));
    assert!(calls_turn(
        "transport.send_turn_with_acceptance(&request, accept, callback)"
    ));
    assert!(calls_turn(
        "transport.send_turn_observed(&request, accept, activity, callback)"
    ));
    assert!(!calls_turn("transport.other()"));
}

#[test]
fn command_output_masks_keys_and_values_from_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let held = "made-up-held-value-77f0";
    for word in [made_up_key(), held.to_owned()] {
        let mut command = crate::harness::ext::wefton_command();
        let output = command
            .current_dir(dir.path())
            .env("EXAMPLE_API_KEY", held)
            .arg(&word)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success());
        assert!(!text.contains(&word), "{text}");
        assert!(text.contains("***"), "{text}");
    }
}

/// A new caller of a coding tool's turn, or a new plain writer in the program,
/// turns this red until it is wired to the scrubber.
#[test]
fn every_turn_caller_and_program_writer_uses_the_scrubber() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let read = |path: &str| std::fs::read_to_string(crates.join(path)).unwrap();
    let main = read("wefton/src/main.rs");
    for plain in [
        "&mut std::io::stdout().lock(),",
        "let mut stderr = std::io::stderr().lock();",
        "let mut output = std::io::stdout();",
    ] {
        assert!(!main.contains(plain), "main.rs writes unchecked: {plain}");
    }
    // Callers that receive a turn's text from a coding tool.
    let wired = [
        ("sessions/src/turn_dispatch.rs", "result.redact()"),
        ("wefton/src/app_entry/tier2_runtime.rs", "result.redact()"),
        ("wefton/src/app_entry/pi_factory.rs", "result.redact()"),
    ];
    // Wrappers that hand the result on to one of the callers above.
    let passing = [
        "execution-ports/src/transport.rs",
        "sessions/src/session_command/host_retained.rs",
        "wefton/src/app_entry/native_runtime_router.rs",
    ];
    for (path, call) in wired {
        assert!(read(path).contains(call), "{path} lost {call}");
    }
    let mut stack = vec![crates.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("target") && !path.ends_with("tests") {
                    stack.push(path);
                }
                continue;
            }
            let name = path.strip_prefix(crates).unwrap().to_string_lossy();
            let name = name.replace('\\', "/");
            if !name.ends_with(".rs") || name.starts_with("transports/") || name.contains("test") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            if calls_turn(&text) {
                assert!(
                    wired.iter().any(|(known, _)| *known == name)
                        || passing.contains(&name.as_str()),
                    "{name} takes a turn's text: scrub it with TurnResult::redact and list it here"
                );
            }
        }
    }
}

#[test]
fn dispatch_turn_has_one_redacting_writer() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let source = std::fs::read_to_string(root.join("sessions/src/turn_dispatch.rs")).unwrap();
    let body = source
        .split("pub fn dispatch_turn(")
        .nth(1)
        .unwrap()
        .split("\nfn not_sent(")
        .next()
        .unwrap();
    // Its lines go to one place, and that place masks them.
    assert_eq!(body.matches("heartbeat_sink()").count(), 1);
    assert!(!body.contains("io::stderr()") && !body.contains("io::stdout()"));
    let sink = source
        .split("fn heartbeat_sink(")
        .nth(1)
        .unwrap()
        .split("\n}\n")
        .next()
        .unwrap();
    assert_eq!(sink.matches("RedactingWriter::new(").count(), 1);
    assert_eq!(sink.matches("Box::new(std::io::std").count(), 0);
}

/// Each output class introduced by the community and launch paths must retain
/// its redaction boundary, even when called without the top-level CLI writer.
#[test]
fn community_and_launch_output_classes_keep_redaction() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
    for (file, start, end, expected) in [
        (
            "wefton/src/runtime_community_command.rs",
            "pub fn run(",
            "#[cfg(test)]",
            "scrub_bytes(text.as_bytes())",
        ),
        (
            "wefton/src/runtime_community_login.rs",
            "fn sign_in(",
            "\n}",
            "RedactingWriter::new(io::stderr())",
        ),
        (
            "transports/src/acp_manifest.rs",
            "impl fmt::Display for ManifestError",
            "impl std::error::Error",
            "scrub_secrets(&self.field",
        ),
        (
            "isolation-backends/src/linux_exec.rs",
            "pub(crate) fn attach_setup_stderr(",
            "\nfn binding_changed(",
            "scrub_secrets(",
        ),
        (
            "wefton/src/red_list_command.rs",
            "fn write_mutation(",
            "\nfn write_listing(",
            "RedactingWriter::new(out)",
        ),
        (
            "wefton/src/red_list_command.rs",
            "fn write_listing(",
            "\npub fn run(",
            "RedactingWriter::new(out)",
        ),
        (
            "isolation-backends/src/runtime_authorization.rs",
            "agents.prepare_community_login(relative)",
            "let mut host_login_pins",
            "scrub_secrets(",
        ),
    ] {
        let source = read(file);
        let body = source
            .split(start)
            .nth(1)
            .unwrap_or_else(|| panic!("{file} lost {start}"));
        let body = body.split(end).next().unwrap();
        assert!(body.contains(expected), "{file}: {start} lost {expected}");
    }
}
