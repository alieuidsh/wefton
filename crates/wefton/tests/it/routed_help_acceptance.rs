//! ACCEPTANCE: every command word routed before the command table in.
//! `main.rs` is listed in the top help, or named below with its reason.
//! A new pre-table routing without a help line turns this red.

/// Routed before the table but never listed in the top help, each with its
/// reason. `host-service` used to hide here; it is listed.
const HIDDEN: &[(&str, &str)] = &[
    (
        "__media-child",
        "internal child protocol, never typed by a person",
    ),
    ("help", "the help command lists the others, not itself"),
];

fn routed_words() -> Vec<String> {
    let main = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs");
    let text = std::fs::read_to_string(&main).expect("main.rs reads");
    let mut words = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("is_some_and") else {
            continue;
        };
        let rest = &line[at..];
        let Some(eq) = rest.find("==") else {
            continue;
        };
        let after = rest[eq + 2..].trim_start();
        let Some(quoted) = after
            .strip_prefix('"')
            .and_then(|tail| tail.find('"').map(|end| &tail[..end]))
        else {
            continue;
        };
        if !quoted.is_empty() && !words.contains(&quoted.to_string()) {
            words.push(quoted.to_string());
        }
    }
    words
}

#[test]
fn top_help_lists_every_routed_word() {
    assert!(
        routed_words().contains(&"host-service".to_string()),
        "the scanner must see the host-service routing"
    );
    let out = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"))
        .arg("help")
        .output()
        .expect("wefton help runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let help = String::from_utf8_lossy(&out.stdout);
    for word in routed_words() {
        if HIDDEN.iter().any(|(hidden, _)| *hidden == word) {
            continue;
        }
        assert!(
            help.contains(&word),
            "routed in main.rs but missing from `wefton help`: {word}"
        );
    }
    // The hidden list names only live routings.
    for (hidden, _) in HIDDEN {
        assert!(
            routed_words().contains(&hidden.to_string()),
            "hidden entry {hidden:?} routes nowhere anymore; drop it"
        );
    }
}

#[test]
fn help_host_service_resolves() {
    let out = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["help", "host-service"])
        .output()
        .expect("wefton help host-service runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("stop"), "{text}");
}
