//! One sentence, on every system, agy included. Every
//! shipped login hint names `wefton login <tool>` — which starts the
//! admitted vendor program and looks at the sign-in afterwards — and no
//! hint names a vendor login command as the person's next step.

use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

const TOOLS: [(&str, &str); 5] = [
    ("openai.codex", "codex"),
    ("meta.muse", "muse"),
    ("xai.grok", "grok"),
    ("github.copilot", "copilot"),
    ("google.agy", "agy"),
];

/// Vendor spellings that must never be a hint's next step. (The vendor's
/// own command still exists inside `wefton login`: it is what the admitted
/// program runs, and the login check commands in these same files keep it.)
const VENDOR_SPELLINGS: [&str; 6] = [
    "codex login",
    "muse login",
    "grok login",
    "copilot login",
    "agy login",
    "antigravity login",
];

fn check_hint(source: &str, runtime: &str, tool: &str, hint: &str) {
    let sentence = format!("wefton login {tool}");
    assert!(
        hint.contains(&sentence),
        "{source} hint for {runtime} names no `{sentence}`: {hint}"
    );
    for vendor in VENDOR_SPELLINGS {
        assert!(
            !hint.contains(vendor),
            "{source} hint for {runtime} still names the vendor command `{vendor}`: {hint}"
        );
    }
}

#[test]
fn native_catalog_login_hints_name_wefton_login() {
    let text =
        std::fs::read_to_string(workspace_root().join("assets/runtimes/runtime_records.json"))
            .expect("read native runtime records");
    let root: serde_json::Value = serde_json::from_str(&text).expect("records parse");
    let profiles = root["profiles"].as_array().expect("profiles array");
    for (runtime, tool) in TOOLS {
        let profile = profiles
            .iter()
            .find(|profile| profile["runtime_id"] == runtime)
            .unwrap_or_else(|| panic!("no native profile for {runtime}"));
        let hint = profile["login_hint"]
            .as_str()
            .unwrap_or_else(|| panic!("no login_hint for {runtime}"));
        check_hint("native catalog", runtime, tool, hint);
    }
}

#[test]
fn acp_manifest_login_hints_name_wefton_login() {
    let profiles = wefton_contracts::runtime_start::acp_profiles();
    for (runtime, tool) in TOOLS {
        let profile = profiles
            .iter()
            .find(|profile| profile["id"] == runtime)
            .unwrap_or_else(|| panic!("no ACP profile for {runtime}"));
        let hint = profile["login"]["hint"]
            .as_str()
            .unwrap_or_else(|| panic!("no login.hint for {runtime}"));
        check_hint("ACP manifest", runtime, tool, hint);
    }
}
