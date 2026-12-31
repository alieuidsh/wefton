pub const AGY_CANONICAL_ID: &str = "google.agy";

pub const AGY_ALIASES: &[&str] = &["agy", "community.agy"];

/// The one spelling of a runtime id: trimmed, lower-cased, and resolved
/// through the alias table for every first-release runtime. Unknown ids
/// (routes, community runtimes, future runtimes) pass through trimmed
/// and lower-cased. Every place that compares or stores runtime ids
/// (command-line flags, records read from the store, routing rules,
/// review diversity) uses this function, so no spelling bypasses a
/// vendor or trust check.
pub fn canonical_runtime_id(id: &str) -> String {
    match id.trim().to_ascii_lowercase().as_str() {
        "agy" | "community.agy" => AGY_CANONICAL_ID.into(),
        "codex" => "openai.codex".into(),
        "claude" => "anthropic.claude".into(),
        "gemini" => "google.gemini".into(),
        "muse" => "meta.muse".into(),
        "copilot" => "github.copilot".into(),
        "grok" => "xai.grok".into(),
        "pi" => "pi.pi".into(),
        "cursor" => "cursor.cursor".into(),
        canonical => canonical.to_owned(),
    }
}

/// The model default declared by a shipped runtime, if any.
pub fn launch_default_model(id: &str) -> Option<&'static str> {
    crate::runtime_start::record(&canonical_runtime_id(id))?["default_model"].as_str()
}

/// The effort default declared by a shipped runtime, if any.
pub fn launch_default_effort(id: &str) -> Option<&'static str> {
    crate::runtime_start::record(&canonical_runtime_id(id))?["default_effort"].as_str()
}

/// Whether a launch of this runtime starts when the agent names no
/// effort at all: its CLI default then applies. Any other runtime
/// needs an effort from the agent, the policy cell, or its profile.
pub fn launch_effort_optional(id: &str) -> bool {
    id.starts_with("unverified.")
        || matches!(id, "github.copilot" | "copilot" | "xai.grok" | "grok")
}

/// Whether a launch of this runtime historically needed a named
/// effort: only Codex qualifies today. The start no longer fills or
/// refuses on this (an unnamed level means the vendor default); the
/// repair commands still suggest a level for these runtimes. Unknown
/// ids pass (admission judges them).
pub fn launch_requires_effort(id: &str) -> bool {
    matches!(id, "openai.codex" | "codex")
}

/// Whether this release can launch this runtime on this system at all.
/// `os` is `std::env::consts::OS`. Unknown ids pass: admission, not
/// spawn, judges ids the release never shipped.
pub fn launch_supported(id: &str, os: &str) -> bool {
    match id {
        "pi.pi" | "pi" => os == "linux",
        "cursor.cursor" | "cursor" => false,
        "google.agy" | "agy" | "community.agy" => os == "linux",
        _ => true,
    }
}

/// The tools a person signs in with: canonical runtime id, short tool
/// name, and the one sign-in sentence. One table, read by
/// `login_command`, by the `wefton login` tool list, and by the login
/// help words: the vendor's own command is what the admitted program
/// runs, never the next step a person is told.
pub const LOGIN_TOOLS: [(&str, &str, &str); 5] = [
    ("openai.codex", "codex", "wefton login codex"),
    ("meta.muse", "muse", "wefton login muse"),
    ("xai.grok", "grok", "wefton login grok"),
    ("github.copilot", "copilot", "wefton login copilot"),
    (AGY_CANONICAL_ID, "agy", "wefton login agy"),
];

/// The interactive sign-in sentence for a runtime with a `wefton login`
/// tool: one sentence, on every system, agy included.
pub fn login_command(id: &str) -> Option<&'static str> {
    let canonical = canonical_runtime_id(id);
    LOGIN_TOOLS
        .iter()
        .find(|(runtime, _, _)| *runtime == canonical)
        .map(|(_, _, command)| *command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_list::vendor::{Vendor, vendor_of_runtime_model};

    #[test]
    fn agy_aliases_resolve_to_the_canonical_id() {
        assert_eq!(canonical_runtime_id(AGY_CANONICAL_ID), AGY_CANONICAL_ID);
        for alias in AGY_ALIASES {
            assert_eq!(canonical_runtime_id(alias), AGY_CANONICAL_ID, "{alias}");
        }
    }

    #[test]
    fn short_spellings_resolve_to_canonical_ids() {
        for (alias, canonical) in [
            ("agy", "google.agy"),
            ("community.agy", "google.agy"),
            ("codex", "openai.codex"),
            ("claude", "anthropic.claude"),
            ("gemini", "google.gemini"),
            ("muse", "meta.muse"),
            ("copilot", "github.copilot"),
            ("grok", "xai.grok"),
            ("pi", "pi.pi"),
            ("cursor", "cursor.cursor"),
        ] {
            assert_eq!(canonical_runtime_id(alias), canonical, "{alias}");
            assert_eq!(canonical_runtime_id(canonical), canonical, "{canonical}");
        }
    }

    #[test]
    fn spelling_is_trimmed_and_lower_cased() {
        assert_eq!(canonical_runtime_id("  Agy  "), AGY_CANONICAL_ID);
        assert_eq!(canonical_runtime_id("Unverified.demo"), "unverified.demo");
        assert_eq!(canonical_runtime_id(" github.copilot "), "github.copilot");
        assert_eq!(canonical_runtime_id("OpenAI.Codex"), "openai.codex");
        assert_eq!(canonical_runtime_id(""), "");
        assert_eq!(canonical_runtime_id("   "), "");
    }

    #[test]
    fn unknown_ids_pass_through_trimmed_and_lower_cased() {
        for (id, canonical) in [
            ("api.route", "api.route"),
            ("API.Route", "api.route"),
            ("gateway.cli", "gateway.cli"),
            ("community.tool", "community.tool"),
            ("google.agyx", "google.agyx"),
            ("  pi.pi  ", "pi.pi"),
        ] {
            assert_eq!(canonical_runtime_id(id), canonical, "{id}");
        }
    }

    /// Bare spellings use the canonical row for the vendor: the alias
    /// table is the only place outside tests that may name them.
    #[test]
    fn bare_spellings_use_the_canonical_row_for_the_vendor() {
        let label = |runtime: &str, model: &str| {
            vendor_of_runtime_model(runtime, model)
                .label()
                .map(crate::runtime_list::vendor::VendorLabel::into_string)
        };
        assert_eq!(label("copilot", "auto"), None);
        assert_eq!(label("copilot", "gpt-6"), Some("openai".into()));
        assert_eq!(label("codex", ""), Some("openai".into()));
        assert_eq!(label("codex", "mystery-model-9"), Some("openai".into()));
        assert_eq!(label("claude", "unknown"), None);
        assert_eq!(label("claude", "claude-opus"), Some("anthropic".into()));
        assert_eq!(label("cursor", "auto"), None);
        assert_eq!(label("gemini", "gemini-4-neon"), Some("google".into()));
        assert_eq!(label("gemini", "auto"), None);
        assert_eq!(label("agy", "auto"), None);
        assert_eq!(label("agy", "antigravity-default"), None);
        assert_eq!(label("agy", "claude-opus-5-5"), Some("anthropic".into()));
        assert_eq!(label("pi", "auto"), None);
        assert_eq!(label("pi", "kimi-k3.1-pro"), Some("moonshot".into()));
        assert_eq!(label("muse", "mystery-model-9"), Some("meta".into()));
        assert_eq!(label("grok", "mystery-model-9"), Some("xai".into()));
        assert!(Vendor::differs(
            &vendor_of_runtime_model("agy", "claude-opus-5-5"),
            &vendor_of_runtime_model("codex", "gpt-6"),
        ));
        assert!(!Vendor::differs(
            &vendor_of_runtime_model("agy", "auto"),
            &vendor_of_runtime_model("codex", "gpt-6"),
        ));
    }

    #[test]
    fn launch_table_matches_the_shipped_native_profiles() {
        // Short and canonical IDs read the same shipped record.
        let text = include_str!("../../../../assets/runtimes/runtime_records.json");
        let root: serde_json::Value = serde_json::from_str(text).expect("native profiles parse");
        let profiles = root["profiles"].as_array().expect("profiles array");
        assert!(!profiles.is_empty());
        for profile in profiles {
            let id = profile["runtime_id"].as_str().expect("runtime_id");
            let short = id.rsplit('.').next().unwrap_or(id);
            let default_model = profile["default_model"].as_str();
            let default_effort = profile["default_effort"].as_str();
            for key in [id, short] {
                assert_eq!(launch_default_model(key), default_model, "{key}");
                assert_eq!(launch_default_effort(key), default_effort, "{key}");
            }
            // Codex is the only native launch that refuses an unnamed
            // effort: every other native has a profile default or takes
            // the CLI default.
            let requires = default_effort.is_none() && !launch_effort_optional(id);
            assert_eq!(launch_requires_effort(id), requires, "{id}");
            assert_eq!(launch_requires_effort(short), requires, "{short}");
        }
    }

    #[test]
    fn launch_support_matches_first_release_transports() {
        // cursor has no working transport in this release; pi and agy
        // launch on Linux only.
        for os in ["linux", "windows", "macos"] {
            assert_eq!(launch_supported("pi.pi", os), os == "linux");
            assert!(!launch_supported("cursor.cursor", os));
            assert_eq!(launch_supported("google.agy", os), os == "linux");
            for id in [
                "openai.codex",
                "meta.muse",
                "xai.grok",
                "github.copilot",
                "unverified.community",
            ] {
                assert!(launch_supported(id, os), "{id} on {os}");
            }
        }
        assert!(launch_supported("test.stub", "linux"));
    }

    #[test]
    fn login_commands_name_the_wefton_sign_in_command() {
        // One sentence on every system, agy included:
        // `wefton login <tool>` starts the admitted program and looks at
        // the sign-in afterwards. The vendor's own command is what that
        // program runs, never the next step a person is told.
        for (id, command) in [
            ("openai.codex", "wefton login codex"),
            ("codex", "wefton login codex"),
            ("meta.muse", "wefton login muse"),
            ("muse", "wefton login muse"),
            ("xai.grok", "wefton login grok"),
            ("grok", "wefton login grok"),
            ("github.copilot", "wefton login copilot"),
            ("copilot", "wefton login copilot"),
            ("google.agy", "wefton login agy"),
            ("agy", "wefton login agy"),
            ("community.agy", "wefton login agy"),
        ] {
            assert_eq!(login_command(id), Some(command), "{id}");
        }
        // The tool table's agy name is the agy alias table's name.
        assert_eq!(LOGIN_TOOLS[4].1, AGY_ALIASES[0]);
        assert_eq!(login_command("pi.pi"), None);
    }
}
